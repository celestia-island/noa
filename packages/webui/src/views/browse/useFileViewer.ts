// One page-scoped file viewer: the open flag, the path the dialog titles,
// the five-way state and the retry. The blob id comes straight from the
// listing the row came from, so reading a file is exactly one `blob.get`.
//
// The open sequence is bumped per read: a slow blob answering after the
// reader opened another file lands nowhere instead of overwriting the
// newer file's body. Both tree browsers (snapshot detail and repository
// code) own the same contract through this one composable.

import { ref } from "vue";

import { gateway } from "@/api/gateway";
import { toGatewayError } from "@/composables/useAsyncData";

import { decodeBlobText } from "./blobText";
import type { FileViewerState } from "./FileViewerDialog";

export interface FileBlobTarget {
  /** The blob id the listing already carries. */
  id: string;
  /** The full path shown as the dialog's title. */
  path: string;
}

export function useFileViewer() {
  const open = ref(false);
  const path = ref("");
  const state = ref<FileViewerState>({ kind: "loading" });
  let current: FileBlobTarget | null = null;
  /** Bumped per open: a slow read must not overwrite a newer file's body. */
  let seq = 0;

  async function openBlob(target: FileBlobTarget): Promise<void> {
    current = target;
    path.value = target.path;
    open.value = true;
    const mine = ++seq;
    state.value = { kind: "loading" };
    try {
      const blob = await gateway.getBlob({ hash: target.id });
      if (mine !== seq) return;
      const decoded = decodeBlobText(blob);
      state.value =
        decoded.kind === "text"
          ? { kind: "ready", text: decoded.text }
          : { kind: "unavailable" };
    } catch (error) {
      if (mine !== seq) return;
      state.value = { kind: "error", error: toGatewayError(error) };
    }
  }

  function retry(): void {
    if (current) void openBlob(current);
  }

  /** Close the dialog and drop whatever read is in flight: a project or
   *  snapshot switch leaves no file open, and a late blob lands nowhere. */
  function reset(): void {
    seq += 1;
    current = null;
    open.value = false;
    path.value = "";
    state.value = { kind: "loading" };
  }

  return { open, path, state, openBlob, retry, reset };
}
