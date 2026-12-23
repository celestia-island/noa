// A user-authored body as markdown: a request's description, an issue's body,
// a comment on either. ONE wrapper for the whole console, over hikari's
// HMarkdownRenderer — the parse and the sanitise belong to the markdown
// island (`marked`, DOMPurify and the sweep that follows it), never to
// anything on this side of the import.
//
// What this component owns, once:
//
//   * the wrapper class — `.noa-prose` carries the console's reading measure
//     (src/styles/app.scss), and the sheet says how the renderer's own
//     typography is met inside it;
//   * NO `loading` prop. The renderer's `loading` is a caller-driven overlay
//     for a body that is still STREAMING in, and it paints for as long as the
//     prop is true — it knows nothing about the island. What the island does
//     on a page's first body is load its two engines (two dynamic imports,
//     once per page load) and keep the body EMPTY meanwhile, never plain text;
//     every body after that lands a microtask after its content. A spinner
//     held across that gap would need a signal the renderer does not give,
//     and one flashed on every detail page is the wrong trade for a blank
//     line that lasts one chunk load;
//   * the cross-references (slice 7i, components/refs.ts): after each parse,
//     the body's text is scanned for `#7` / `!7` / `@name`, the whole batch
//     is resolved in ONE `refs.resolve` call, and the pass wraps what
//     resolved in real anchors. The server resolves because the two number
//     spaces are independent and the console never guesses; the pass is pure
//     DOM surgery with no markup of its own (contracts.test.ts).
//
// THE HOOK: a MutationObserver on the wrapper (childList, subtree). The
// renderer writes its body wholesale on every parse — once from its own
// render patch and again in the `nextTick` of its parse sequence, where it
// also re-seats a same-body flip from the pristine markup, which REPLACES
// the anchors this pass made. Neither moment reaches this component as a
// prop or an event (the parse itself awaits the island's lazy engines and
// is coalesced on a timer), so a `watch` on `content` could only guess when
// the body is ready. Observing the DOM write itself is the one hook that
// needs no guess: every write is a mutation batch, every batch runs the scan
// again, and the scan is idempotent (an already-linked body has nothing left
// to ask, so no call is made and nothing is rewritten).
//
// Ordering: a batch that arrives while an answer is in flight bumps a
// monotonic token, so the older answer is dropped instead of being applied to
// a body it never described; the in-flight promise is shared, so the two
// writes of ONE parse still cost ONE call.
//
// PRECONDITION for any future host change: the console installs NO mermaid
// engine (`globalThis.hkMermaidParser`) and no syntax highlighter, so a
// fenced block is an escaped code block. If an engine is ever installed,
// EVERY ```mermaid fence in a body mounts its own renderer sub-app with no
// per-body budget — install a fence budget upstream before doing that.
//
// The callers keep their own decisions: an EMPTY description is not rendered
// at all (the page shows its no-body copy instead), and the edit forms show
// the raw SOURCE in a textarea. This component is only the read side.

import { defineComponent, onBeforeUnmount, onMounted, ref, watch } from "vue";

import { HMarkdownRenderer } from "@celestia-island/hikari";

import { gateway } from "@/api/gateway";
import type { RefInput, RefResolution } from "@/bindings";
import { useLocale, useT } from "@/i18n";

import { bodyReferences, indexResolutions, linkReferences, refKey, retitleReferences, type RefLabels } from "./refs";

/** The server's per-call cap on references (`refs.resolve`): a batch over it
 *  is refused whole, so the console never sends one. */
export const REF_BATCH_CAP = 100;

export const ProseBody = defineComponent({
  name: "ProseBody",
  props: {
    /** The body exactly as stored: the markdown SOURCE. */
    content: { type: String, required: true },
  },
  setup(props) {
    const { t } = useT();
    const root = ref<HTMLElement>();

    // The tooltip texts, read from the live table each time they are built.
    const labels: RefLabels = {
      issue: (number, title) => t("refs.issue", { number, title }),
      mergeRequest: (number, title) => t("refs.mergeRequest", { number, title }),
      user: (name) => t("refs.user", { name }),
    };

    // The resolution cache, held PER BODY: a ref key -> the promise of the
    // server's answer (in flight or settled). The same ref asked again by
    // a later scan of this body -- the second write of a parse, a re-scan
    // after a chrome mutation -- costs nothing. A call that failed resolves
    // to null and is remembered for the body's lifetime: the text stays
    // plain and nothing retries behind the reader's back.
    const resolutions = new Map<string, Promise<RefResolution | null>>();
    // The answers the last pass applied, kept so a locale switch can
    // re-translate their titles without asking again.
    let applied: Map<string, RefResolution> | null = null;
    // Monotonic scan token: an answer is applied only while its scan is the
    // newest, so a late answer never lands on a body it did not describe.
    let scan = 0;
    let mounted = true;

    // The hook (see the header): the wrapper's subtree. The pass itself
    // writes inside it, so it disconnects around its own writes and
    // reconnects after -- reconnecting drops the records it caused.
    const observer = typeof MutationObserver === "function" ? new MutationObserver(() => void link()) : null;

    function rendered(): HTMLElement | null {
      return root.value?.querySelector(".hk-markdown-body") ?? null;
    }

    function observe(): void {
      if (observer && mounted && root.value) observer.observe(root.value, { childList: true, subtree: true });
    }

    async function link(): Promise<void> {
      const body = rendered();
      if (!body) return;
      const refs = bodyReferences(body);
      if (refs.length === 0) return;
      const token = ++scan;
      const answered = await resolveBatch(refs);
      // A newer scan owns the body (a re-parse, a new content), or the
      // component is gone (the wrapper holds another element or nothing):
      // this answer described neither.
      if (token !== scan || !mounted || rendered() !== body) return;
      applied = answered;
      observer?.disconnect();
      linkReferences(body, answered, labels);
      observe();
    }

    /** The server refuses a batch over its cap whole, so a body with more
     *  distinct references than that (a tracking issue) is asked in chunks,
     *  each within it. One chunk per call; every ref of the body is still
     *  asked exactly once. */
    function chunk<T>(items: T[], size: number): T[][] {
      const out: T[][] = [];
      for (let index = 0; index < items.length; index += size) out.push(items.slice(index, index + size));
      return out;
    }

    /** The answers for `refs`, asking the server for every ref this body has
     *  not asked about yet, in chunks of the server's cap. */
    async function resolveBatch(refs: RefInput[]): Promise<Map<string, RefResolution>> {
      const fresh = refs.filter((ref) => !resolutions.has(refKey(ref.kind, ref.value)));
      for (const part of chunk(fresh, REF_BATCH_CAP)) {
        // A refusal or a transport failure resolves to nothing: every
        // reference of the batch then stays the text the author wrote.
        const pending: Promise<Map<string, RefResolution>> = gateway
          .resolveRefs(part)
          .then(indexResolutions, () => new Map<string, RefResolution>());
        for (const ref of part) {
          const key = refKey(ref.kind, ref.value);
          resolutions.set(key, pending.then((byKey) => byKey.get(key) ?? null));
        }
      }
      const answered = new Map<string, RefResolution>();
      for (const ref of refs) {
        const key = refKey(ref.kind, ref.value);
        const resolution = await resolutions.get(key);
        if (resolution) answered.set(key, resolution);
      }
      return answered;
    }

    onMounted(observe);
    onBeforeUnmount(() => {
      mounted = false;
      observer?.disconnect();
    });

    // A language switch repaints the page through Vue, but the pass ran
    // outside any render effect: the titles it wrote are re-translated in
    // place, with the answers already in hand.
    watch(useLocale(), () => {
      const body = rendered();
      if (body && applied) retitleReferences(body, applied, labels);
    });

    return () => (
      <div class="noa-prose" ref={root}>
        <HMarkdownRenderer content={props.content} />
      </div>
    );
  },
});
