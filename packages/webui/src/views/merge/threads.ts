// Every review thread of one request, read page by page.
//
// `prs.threads.list` answers ONE page -- the server's default 50 threads,
// each windowed to its newest posts -- plus the cursor the next page starts
// at, so neither the Discussion tab's card nor the Changes tab's gutter
// ever receives the whole request in one answer. Both still want the WHOLE
// list, exactly what they showed before the list was paged, so this walks
// `next` until the server answers `null`. The walk is bounded: the store
// caps a request at 500 threads, so a default page never needs more than
// ten rounds; [MAX_THREAD_PAGES] is the hard stop, past that cap, and a
// server that keeps answering a cursor gets `complete: false` reported
// instead of a loop that never ends. A refused page refuses the whole read,
// exactly like the single call it replaces.

import { gateway } from "@/api/gateway";
import type { PrThreadsListResult, PrThreadSummary } from "@/bindings";

/** The whole list as the two tabs read it: the head tree the FIRST page
 *  named (every page carries the same one unless the head moved mid-walk),
 *  every thread in id order, and whether the walk reached the end. */
export interface AllThreads {
  headTree: string;
  threads: PrThreadSummary[];
  complete: boolean;
}

/** Where the walk stops even if the server keeps naming a cursor: sixteen
 *  pages of the default size (800 threads) stand past the store's 500-thread
 *  cap, so `complete: false` can only mean a server that misbehaves. */
export const MAX_THREAD_PAGES = 16;

/** One page read: the gateway's `listThreads`, or whatever a test hands in. */
export type ThreadsPageReader = (page: { number: number; limit?: number; after?: number }) => Promise<PrThreadsListResult>;

/** Walk the request's thread list to its end, page by page, with the
 *  server's default page size (no `limit` rides). */
export async function loadAllThreads(
  number: number,
  list: ThreadsPageReader = (page) => gateway.listThreads(page),
): Promise<AllThreads> {
  const threads: PrThreadSummary[] = [];
  let headTree = "";
  let after: number | undefined;
  for (let page = 0; page < MAX_THREAD_PAGES; page += 1) {
    const result = await list(after === undefined ? { number } : { number, after });
    if (page === 0) headTree = result.head_tree;
    threads.push(...result.threads);
    // `null` ends the walk. A page carrying no cursor at all (an older
    // server, a bare fixture) is the end too -- never loop forever.
    if (result.next === null || result.next === undefined) {
      return { headTree, threads, complete: true };
    }
    after = result.next;
  }
  return { headTree, threads, complete: false };
}
