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
//     line that lasts one chunk load.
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

import { defineComponent } from "vue";

import { HMarkdownRenderer } from "@celestia-island/hikari";

export const ProseBody = defineComponent({
  name: "ProseBody",
  props: {
    /** The body exactly as stored: the markdown SOURCE. */
    content: { type: String, required: true },
  },
  setup(props) {
    return () => (
      <div class="noa-prose">
        <HMarkdownRenderer content={props.content} />
      </div>
    );
  },
});
