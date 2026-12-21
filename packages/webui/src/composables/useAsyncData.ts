// The console's data-loading primitive: one shape for every page.
//
// A page declares its loader once and gets back the four things every view
// in this console shows — data, a loading flag, the failure, and a retry —
// plus, for list/dashboard pages, the family's auto-refresh wiring
// (`useAutoRefresh` on the 30 s page cadence). There is no refresh button
// anywhere in the console (2026-12-03 family ruling): a page either polls
// or shows data it loaded once, and a page that falls behind paints the
// status bar's freshness light yellow, whose click re-runs the lane.

import { computed, ref, shallowRef, type Ref } from "vue";

import { PAGE_POLL_INTERVAL_MS, useAutoRefresh } from "@celestia-island/hikari";

import { GatewayError } from "@/api/types";

export interface AsyncDataOptions {
  /** Load immediately on setup (default true). */
  immediate?: boolean;
  /** Poll on the family page cadence (list and dashboard pages only). */
  poll?: boolean;
  /** Lane label for the status bar's freshness popover (a resolved string,
   *  so a locale switch reapplies it through the caller's own computed). */
  label?: () => string;
  /** Pause the lane: no polls while true, and the loader is not called (the
   *  last data stands). A page sets this after a verdict that will not change
   *  on its own — a 403 on an admin-only read — so the status light does not
   *  stay yellow over a request that is never going to succeed. */
  pause?: Ref<boolean> | (() => boolean);
}

export interface AsyncData<T> {
  data: Ref<T | null>;
  loading: Ref<boolean>;
  error: Ref<GatewayError | null>;
  reload: () => Promise<void>;
  /** True once a loader has completed at least once. */
  settled: Ref<boolean>;
}

export function useAsyncData<T>(loader: () => Promise<T>, options: AsyncDataOptions = {}): AsyncData<T> {
  const data = shallowRef<T | null>(null) as Ref<T | null>;
  const loading = ref(false);
  const error = shallowRef<GatewayError | null>(null);
  const settled = ref(false);
  /** Bumped per reload: only the NEWEST read may write. A loader the
   *  reader has already moved past (a deeper directory answering after the
   *  root crumb) must not land over the answer that replaced it, nor clear
   *  the flag that belongs to the read still in flight. */
  let seq = 0;

  const paused = () => (typeof options.pause === "function" ? options.pause() : (options.pause?.value ?? false));

  async function reload(): Promise<void> {
    if (paused() && settled.value) return;
    const mine = ++seq;
    loading.value = true;
    error.value = null;
    try {
      const next = await loader();
      if (mine !== seq) return;
      data.value = next;
    } catch (caught) {
      if (mine !== seq) return;
      error.value = toGatewayError(caught);
    } finally {
      // A superseded read owns neither flag: `loading` is the newer read's
      // verdict to give, and the lane has not settled until THAT one lands.
      if (mine === seq) {
        loading.value = false;
        settled.value = true;
      }
    }
  }

  if (options.immediate !== false) {
    void reload();
  }

  if (options.poll) {
    useAutoRefresh(() => reload(), {
      intervalMs: PAGE_POLL_INTERVAL_MS,
      label: options.label,
      loading,
      error,
      visible: () => !paused(),
    });
  }

  return { data, loading, error, reload, settled };
}

/** Normalize anything thrown inside a loader into the console's one error
 *  type, so a page can key its copy off `kind` instead of parsing strings. */
export function toGatewayError(caught: unknown): GatewayError {
  if (caught instanceof GatewayError) return caught;
  return new GatewayError(caught instanceof Error ? caught.message : String(caught), "unknown", 0);
}

export interface ErrorCopy {
  title: string;
  description: string;
}

/** The one place an error kind becomes user-facing copy. */
export function useErrorCopy(
  error: Ref<GatewayError | null>,
  t: (key: string) => string,
) {
  return computed<ErrorCopy>(() => {
    const kind = error.value?.kind ?? "unknown";
    switch (kind) {
      case "unauthorized":
        return {
          title: t("error.unauthorized.title"),
          description: t("error.unauthorized.description"),
        };
      case "forbidden":
        return {
          title: t("error.forbidden.title"),
          description: t("error.forbidden.description"),
        };
      case "notFound":
        return {
          title: t("error.notFound.title"),
          description: t("error.notFound.description"),
        };
      case "network":
        return {
          title: t("error.network.title"),
          description: t("error.network.description"),
        };
      case "server":
        return {
          title: t("error.server.title"),
          description: t("error.server.description"),
        };
      default:
        return {
          title: t("error.title"),
          description: error.value?.message || t("error.description"),
        };
    }
  });
}

/** Wrap a loader so a 403 LATCHES the lane paused: the role will not change
 *  on its own, so the page stops asking every 30 s, the status light stays
 *  green, and the page reads `paused.value` to hide what the role cannot see.
 * Every other error passes through unchanged (still stale, still retried). */
export function useForbiddenPause() {
  const paused = ref(false);
  return {
    paused,
    pause: () => paused.value,
    wrap: <T>(loader: () => Promise<T>) => async (): Promise<T> => {
      try {
        return await loader();
      } catch (error) {
        if (error instanceof GatewayError && error.kind === "forbidden") paused.value = true;
        throw error;
      }
    },
  };
}
