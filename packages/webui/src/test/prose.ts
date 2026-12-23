// The markdown island's warm-up and settle, for every suite that asserts on
// a rendered body (ProseBody over hikari's HMarkdownRenderer).
//
// The renderer loads its two engines (`marked`, DOMPurify) on the FIRST
// parse in a module graph — two dynamic imports whose end a fixed settle
// cannot see. Every page in a test file shares one graph, so warming it
// ONCE before the first mount turns every later body into microtasks, which
// the suites' own `settle()` already covers. The probe mounts the console's
// real ProseBody: no reach into hikari's internals, no stub of the island —
// the sanitiser a test sees is the one this realm runs.
//
// A body counts as parsed once it holds ANYTHING and is not the renderer's
// plain fallback: under happy-dom the first element of a body comes back
// unwrapped (a one-line body is bare text, no element child), so element
// children are not the signal — the renderer's empty initial body is. The
// `<pre class="hk-md-plain">` the renderer shows when its own parse threw is
// NOT rendered markdown, so it must not satisfy the probe either.

import { createApp, h, nextTick } from "vue";

import { ProseBody } from "@/components/ProseBody";

/** The cold load (two engine imports, transformed on first use) can take
 *  seconds under a full parallel run; the hook that awaits it gets this. */
export const PROSE_WARM_UP_MS = 60_000;

const PROSE_BODY = ".noa-prose .hk-markdown-body";

function parsed(host: Element): boolean {
  return [...host.querySelectorAll(PROSE_BODY)].every(
    (body) => body.childNodes.length > 0 && !body.querySelector(".hk-md-plain"),
  );
}

/** Wait for `ready` in short macrotask steps — the way hikari's own suite
 *  waits for the island — and name what never came if it never does. */
export async function waitForProse(ready: () => boolean, what: string, budgetMs = 20_000): Promise<void> {
  const deadline = Date.now() + budgetMs;
  while (!ready()) {
    if (Date.now() > deadline) throw new Error(`the markdown body never rendered: ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 5));
    await nextTick();
  }
}

/** Load the island's engines once for this test file:
 *  `beforeAll(warmProse, PROSE_WARM_UP_MS)`. */
export async function warmProse(): Promise<void> {
  const host = document.createElement("div");
  document.body.appendChild(host);
  const app = createApp({ render: () => h(ProseBody, { content: "warm" }) });
  app.mount(host);
  try {
    await waitForProse(() => parsed(host), "the warm-up probe", PROSE_WARM_UP_MS);
  } finally {
    app.unmount();
    host.remove();
  }
}

/** Wait until every NON-EMPTY body under `root` has parsed (an empty
 *  content renders nothing by design — the callers show their own no-body
 *  copy instead of mounting one). */
export async function settleProse(root: Element, what = "the rendered bodies"): Promise<void> {
  await waitForProse(() => parsed(root), what);
}
