import { flushPromises, mount, type VueWrapper } from "@vue/test-utils";
import { beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { defineComponent, nextTick, ref } from "vue";

import { provideHyperlinkCoordinator } from "@celestia-island/hikari";

import { installHyperlinkCoordinator } from "@/app/hyperlinks";
import { setRpcClientFactory } from "@/api/gateway";
import type { RefResolution } from "@/bindings";
import { installNoaI18n, setNoaLocale } from "@/i18n";
import { PROSE_WARM_UP_MS, settleProse, waitForProse, warmProse } from "@/test/prose";
import { canned, FakeRpcHub, refResolver, type Responder } from "@/test/rpcFake";

import { ProseBody, REF_BATCH_CAP } from "./ProseBody";
import { linkReferences, matchReferences, scanReferences } from "./refs";

// Slice 7i: the cross-references inside a rendered body. A merge request and
// an issue are numbered independently, so `#7` is ambiguous by construction
// and the console never guesses: the server resolves (`refs.resolve`), and
// the body links exactly what resolved. These tests pin the scan's grammar,
// the DOM pass, the ONE call a body costs, and the route an anchor takes.
//
// THE REAL ISLAND, NO STUB (warmProse, @/test/prose): the bodies below are
// what the sanitising renderer really produces in this realm, and the pass
// runs over that output exactly as it does in the console.

const ISSUE = { number: 7, title: "Broken button" };
const REQUEST = { number: 7, title: "Add feature" };

/** ProseBody on a holder, so a test can change the body under one instance. */
function mountProse(content: string) {
  const holder = ref(content);
  const wrapper = mount(
    defineComponent({
      setup: () => () => <ProseBody content={holder.value} />,
    }),
  );
  return { wrapper, set: (next: string) => void (holder.value = next) };
}

/** Mount a body, wait for the island to parse it and for the pass to land
 *  `links` reference nodes (zero when nothing resolved). */
async function mountBody(content: string, links: number): Promise<VueWrapper> {
  const { wrapper } = mountProse(content);
  try {
    await settleProse(wrapper.element);
    await waitForProse(() => wrapper.findAll(".noa-ref").length === links, `${links} reference nodes`);
  } catch (caught) {
    wrapper.unmount();
    throw caught;
  }
  return wrapper;
}

/** Every reference node under a wrapper: [href or null, text, title]. */
function refsUnder(wrapper: VueWrapper): [string | null, string, string | undefined][] {
  return wrapper.findAll(".noa-ref").map((node) => [node.attributes("href") ?? null, node.text(), node.attributes("title")]);
}

/** The body's running text with its whitespace collapsed: the renderer's
 *  block boundaries show up as newlines in happy-dom's text(). */
function proseText(wrapper: VueWrapper): string {
  return wrapper.find(".noa-prose").text().replace(/\s+/g, " ").trim();
}

describe("the reference grammar", () => {
  it("reads a number reference outside a longer alphanumeric run", () => {
    expect(scanReferences("see #7, #8 and !9")).toEqual([
      { kind: "number", value: "7" },
      { kind: "number", value: "8" },
      { kind: "number", value: "9" },
    ]);
    // A word character on either side ends the run: part of an identifier,
    // a hex colour, a shouting sentence -- never a reference.
    for (const text of ["foo#7bar", "foo#7", "#7bar", "Hello!7", "#7a", "#0", "#01", "#1234567890"]) {
      expect(scanReferences(text), text).toEqual([]);
    }
    // A trailing hyphen or punctuation is a boundary, not part of the run.
    expect(scanReferences("#7-fix")).toEqual([{ kind: "number", value: "7" }]);
    // The tail of an entity spelling is text, not a reference.
    expect(scanReferences("&#35;7")).toEqual([]);
    expect(scanReferences("R&D #7")).toEqual([{ kind: "number", value: "7" }]);
  });

  it("reads a mention by the registry spelling and keeps emails and URLs text", () => {
    expect(scanReferences("ask @ada or @bob-2, not @Bad-Name")).toEqual([
      { kind: "user", value: "ada" },
      { kind: "user", value: "bob-2" },
    ]);
    for (const text of [
      "me@ada.io",          // an email: the `@` follows a word character
      "@@ada",              // a doubled `@`
      "@Bad-Name",          // the spelling is lowercase
      "@ada_L",             // an underscore is not a name character
      "@ada-Lovelace",      // a name never ends mid-run: not `ada-` either
      "https://host/@ada",  // inside a URL
      "@",                  // no name
    ]) {
      expect(scanReferences(text), text).toEqual([]);
    }
  });

  it("keeps the exact spelling and the position of every match, in order", () => {
    expect(matchReferences("@ada fixed #7 (!7 too)").map((match) => [match.text, match.kind, match.value, match.index])).toEqual([
      ["@ada", "user", "ada", 0],
      ["#7", "number", "7", 11],
      ["!7", "number", "7", 15],
    ]);
  });
});

describe("cross-references inside a rendered body", () => {
  let hub: FakeRpcHub;

  beforeAll(async () => {
    await warmProse();
  }, PROSE_WARM_UP_MS);

  beforeEach(() => {
    installNoaI18n();
    setNoaLocale("en");
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.localStorage.setItem("noa.server_token", "test-token");
    hub = new FakeRpcHub();
    setRpcClientFactory(hub.factory);
  });

  it("links an issue reference to the issue, wearing its title", async () => {
    hub.respond = refResolver({ "number:7": { issue: ISSUE } });
    const wrapper = await mountBody("lead-in\n\nFixes #7.", 1);
    try {
      expect(refsUnder(wrapper)).toEqual([["/issues/7", "#7", "Issue #7: Broken button"]]);
      expect(wrapper.find("a.noa-ref").classes()).toEqual(["noa-ref", "noa-ref-issue"]);
      expect(proseText(wrapper)).toBe("lead-in Fixes #7.");
    } finally {
      wrapper.unmount();
    }
  });

  it("links a request reference to the merge request", async () => {
    hub.respond = refResolver({ "number:7": { merge_request: REQUEST } });
    const wrapper = await mountBody("lead-in\n\nCloses !7", 1);
    try {
      expect(refsUnder(wrapper)).toEqual([["/merge-requests/7", "!7", "Merge request !7: Add feature"]]);
    } finally {
      wrapper.unmount();
    }
  });

  it("renders two anchors when an issue and a request share the number", async () => {
    hub.respond = refResolver({ "number:7": { issue: ISSUE, merge_request: REQUEST } });
    const wrapper = await mountBody("lead-in\n\nSee #7.", 2);
    try {
      // `#7` the issue, then `!7` the request: each with its own sigil and
      // title, side by side where the author wrote one spelling.
      expect(refsUnder(wrapper)).toEqual([
        ["/issues/7", "#7", "Issue #7: Broken button"],
        ["/merge-requests/7", "!7", "Merge request !7: Add feature"],
      ]);
      expect(proseText(wrapper)).toBe("lead-in See #7!7.");
    } finally {
      wrapper.unmount();
    }
    // A `!7` under the same number names the request alone: one anchor.
    hub.respond = refResolver({ "number:7": { issue: ISSUE, merge_request: REQUEST } });
    const spelled = await mountBody("lead-in\n\nSee !7.", 1);
    try {
      expect(refsUnder(spelled)).toEqual([["/merge-requests/7", "!7", "Merge request !7: Add feature"]]);
    } finally {
      spelled.unmount();
    }
  });

  it("links a `#N` to the request when only a request is stored, and leaves an unresolved reference as text", async () => {
    hub.respond = refResolver({ "number:7": { merge_request: REQUEST } });
    const request = await mountBody("lead-in\n\n#7", 1);
    try {
      expect(refsUnder(request)).toEqual([["/merge-requests/7", "#7", "Merge request !7: Add feature"]]);
    } finally {
      request.unmount();
    }

    // Nothing stored, and a `!N` with only an issue: both stay plain text.
    hub.respond = refResolver({ "number:7": { issue: ISSUE } });
    const plain = await mountBody("lead-in\n\n#8 and !7 and #7", 1);
    try {
      expect(refsUnder(plain)).toEqual([["/issues/7", "#7", "Issue #7: Broken button"]]);
      expect(proseText(plain)).toBe("lead-in #8 and !7 and #7");
    } finally {
      plain.unmount();
    }
  });

  it("renders a known user as a span with no href, and an unknown one as text", async () => {
    hub.respond = refResolver({ "user:ada": { user: { name: "ada" } } });
    const wrapper = await mountBody("lead-in\n\nThanks @ada, cc @nobody.", 1);
    try {
      const user = wrapper.find("span.noa-ref-user");
      expect(user.exists()).toBe(true);
      expect(user.attributes("href")).toBeUndefined();
      expect(user.attributes("title")).toBe("User ada");
      expect(user.text()).toBe("@ada");
      expect(wrapper.findAll(".noa-prose a")).toHaveLength(0);
      expect(proseText(wrapper)).toBe("lead-in Thanks @ada, cc @nobody.");
    } finally {
      wrapper.unmount();
    }
  });

  it("never links inside code or an existing anchor", async () => {
    hub.respond = refResolver({ "number:7": { issue: ISSUE } });
    const wrapper = await mountBody("lead-in\n\n`#7` and [#7](https://example.com/x) and [also](/issues/8)", 0);
    try {
      expect(wrapper.findAll(".noa-ref")).toHaveLength(0);
      expect(wrapper.find(".noa-prose code").text()).toBe("#7");
      // The author's own links stand as written: same hrefs, same text.
      expect(wrapper.findAll(".noa-prose a").map((anchor) => [anchor.attributes("href"), anchor.text()])).toEqual([
        ["https://example.com/x", "#7"],
        ["/issues/8", "also"],
      ]);
      // The skip surfaces are never even asked about: the scan walks the
      // same subtrees the pass would rewrite.
      expect(hub.calls("refs.resolve")).toEqual([]);
    } finally {
      wrapper.unmount();
    }
  });

  it("asks the server ONCE for the whole batch, in first-seen order, and remembers the answers for the body", async () => {
    hub.respond = refResolver({
      "number:7": { issue: ISSUE },
      "number:8": { merge_request: { number: 8, title: "Second" } },
      "user:ada": { user: { name: "ada" } },
    });
    const { wrapper, set } = mountProse("lead-in\n\n#7 and #7 again, !8, @ada, @ada, #7");
    try {
      await settleProse(wrapper.element);
      await waitForProse(() => wrapper.findAll(".noa-ref").length === 6, "the six reference nodes");
      // Duplicates collapse: every distinct ref once, in the order the body
      // first spells it, in ONE call for the whole body.
      expect(hub.calls("refs.resolve").map((call) => call.params)).toEqual([
        {
          refs: [
            { kind: "number", value: "7" },
            { kind: "number", value: "8" },
            { kind: "user", value: "ada" },
          ],
        },
      ]);
      expect(wrapper.findAll(".noa-ref-issue")).toHaveLength(3);
      expect(wrapper.findAll(".noa-ref-request")).toHaveLength(1);
      expect(wrapper.findAll(".noa-ref-user")).toHaveLength(2);

      // A new body under the SAME instance: the renderer re-seats the markup
      // (the old anchors are gone), and only the ref not yet answered is
      // asked about -- the resolved `#7` is linked from the cache.
      set("lead-in\n\n#7 and #9");
      await waitForProse(() => wrapper.findAll(".noa-ref").length === 1 && wrapper.find(".noa-prose").text().includes("#9"), "the re-linked body");
      expect(hub.calls("refs.resolve").map((call) => call.params)).toEqual([
        { refs: [{ kind: "number", value: "7" }, { kind: "number", value: "8" }, { kind: "user", value: "ada" }] },
        { refs: [{ kind: "number", value: "9" }] },
      ]);
      expect(refsUnder(wrapper)).toEqual([["/issues/7", "#7", "Issue #7: Broken button"]]);
      expect(proseText(wrapper)).toBe("lead-in #7 and #9");
    } finally {
      wrapper.unmount();
    }
  });

  it("leaves every reference as text when the server answers nothing", async () => {
    // The canned fallback a page test answers an unlisted method with: not
    // an array of resolutions, so nothing links and nothing throws.
    hub.respond = canned({}, []);
    const wrapper = await mountBody("lead-in\n\n#7 and @ada", 0);
    try {
      expect(proseText(wrapper)).toBe("lead-in #7 and @ada");
      expect(wrapper.findAll(".noa-prose a, .noa-prose span")).toHaveLength(0);
    } finally {
      wrapper.unmount();
    }
    // A refused call (the guard's -32005) resolves to nothing as well.
    const refusal: Responder = () => {
      throw new Error("transport gone");
    };
    hub.respond = refusal;
    const refused = await mountBody("lead-in\n\n#7 and @ada", 0);
    try {
      expect(proseText(refused)).toBe("lead-in #7 and @ada");
    } finally {
      refused.unmount();
    }
  });

  it("routes an issue anchor through the console's coordinator, never a new tab", async () => {
    hub.respond = refResolver({ "number:7": { issue: ISSUE } });
    const wrapper = await mountBody("lead-in\n\nFixes #7.", 1);
    const open = vi.spyOn(window, "open").mockReturnValue(null);
    const push = vi.fn();
    installHyperlinkCoordinator({ push });
    try {
      const before = window.location.href;
      const click = new MouseEvent("click", { bubbles: true, cancelable: true });
      wrapper.find("a.noa-ref").element.dispatchEvent(click);
      await flushPromises();
      // The renderer's delegated handler owns the activation and hands the
      // href to the coordinator app/hyperlinks installed: the route changes
      // in place, no new tab, no reload.
      expect(click.defaultPrevented).toBe(true);
      expect(push).toHaveBeenCalledWith("/issues/7");
      expect(open).not.toHaveBeenCalled();
      expect(window.location.href).toBe(before);
    } finally {
      open.mockRestore();
      provideHyperlinkCoordinator(null);
      wrapper.unmount();
    }
  });

  it("re-translates the titles in place on a language switch", async () => {
    hub.respond = refResolver({ "number:7": { issue: ISSUE, merge_request: REQUEST } });
    const wrapper = await mountBody("lead-in\n\n#7", 2);
    try {
      setNoaLocale("zh-Hans");
      await nextTick();
      await flushPromises();
      expect(refsUnder(wrapper)).toEqual([
        ["/issues/7", "#7", "议题 #7：Broken button"],
        ["/merge-requests/7", "!7", "合并请求 !7：Add feature"],
      ]);
      // No new call: the answers already in hand carry the titles.
      expect(hub.count("refs.resolve")).toBe(1);
    } finally {
      wrapper.unmount();
      setNoaLocale("en");
    }
  });

  it("is idempotent over an already-linked body and counts what it renders", () => {
    const body = document.createElement("div");
    body.textContent = "x #7 y @ada z #8";
    const resolved = new Map<string, RefResolution>([
      ["number:7", { kind: "number", value: "7", issue: ISSUE, merge_request: null, user: null }],
      ["user:ada", { kind: "user", value: "ada", issue: null, merge_request: null, user: { name: "ada" } }],
    ]);
    const labels = { issue: (n: number, title: string) => `I#${n} ${title}`, mergeRequest: (n: number, title: string) => `M!${n} ${title}`, user: (name: string) => `U ${name}` };
    expect(linkReferences(body, resolved, labels)).toBe(2);
    expect(body.innerHTML).toBe("x <a class=\"noa-ref noa-ref-issue\" href=\"/issues/7\" data-noa-ref=\"number:7\" data-noa-target=\"issue\" title=\"I#7 Broken button\">#7</a> y <span class=\"noa-ref noa-ref-user\" data-noa-ref=\"user:ada\" title=\"U ada\">@ada</span> z #8");
    // A second pass over the same body makes nothing and changes nothing.
    expect(linkReferences(body, resolved, labels)).toBe(0);
    expect(body.querySelectorAll(".noa-ref")).toHaveLength(2);
  });
});

describe("the reference pass across chunk boundaries, late answers and unmount", () => {
  let hub: FakeRpcHub;

  beforeAll(warmProse, PROSE_WARM_UP_MS);

  beforeEach(() => {
    installNoaI18n();
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.localStorage.setItem("noa.server_token", "test-token");
    hub = new FakeRpcHub();
    setRpcClientFactory(hub.factory);
  });

  it("asks a body with more references than the server cap in chunks, and links every one", async () => {
    // The server refuses a batch over 100 whole; a tracking issue names
    // more than that, and an un-chunked call left ALL of them plain text.
    const table: Parameters<typeof refResolver>[0] = {};
    const numbers: string[] = [];
    for (let n = 1; n <= 205; n += 1) {
      const value = String(n);
      numbers.push(value);
      table["number:" + value] = { issue: { number: n, title: "Issue " + value } };
    }
    hub.respond = refResolver(table);
    const { wrapper } = mountProse("lead-in\n\n" + numbers.map((n) => "#" + n).join(" "));
    try {
      await settleProse(wrapper.element);
      await waitForProse(() => wrapper.findAll(".noa-ref").length === 205, "all 205 references");
      const calls = hub.calls("refs.resolve");
      expect(calls).toHaveLength(3);
      // The cap is the server's: three calls, the first two at the cap.
      expect(REF_BATCH_CAP).toBe(100);
      expect(calls.map((call) => (call.params as { refs: unknown[] }).refs.length)).toEqual([
        REF_BATCH_CAP,
        REF_BATCH_CAP,
        5,
      ]);
      // Chunked, not repeated: every ref asked exactly once.
      const asked = calls.flatMap((call) => (call.params as { refs: { value: string }[] }).refs).map((ref) => ref.value);
      expect(new Set(asked).size).toBe(205);
      expect(wrapper.findAll(".noa-ref-issue")).toHaveLength(205);
    } finally {
      wrapper.unmount();
    }
  });

  it("drops a late answer that described a previous body", async () => {
    // #7 is asked for the FIRST body; the answer is held; the body is
    // replaced by one that asks #8 and gets it at once; the held #7
    // answer lands last and must not wrap #7 on the new body -- which
    // does not contain it -- nor overwrite the applied answers.
    const base = refResolver({
      "number:7": { issue: ISSUE },
      "number:8": { issue: { number: 8, title: "Eighth" } },
    });
    const releases: (() => void)[] = [];
    hub.respond = async (call) => {
      if (call.method === "refs.resolve") {
        // EVERY call is held until the test releases it, in call order.
        await new Promise<void>((resolve) => releases.push(resolve));
      }
      return base(call);
    };
    const { wrapper, set } = mountProse("lead-in\n\n#7");
    try {
      await settleProse(wrapper.element);
      await waitForProse(() => releases.length === 1, "the first call");
      // Scan A (#7) is held. Replace the body: the renderer rewrites the
      // SAME element, so scan B (#8) is a newer scan of the same node --
      // the one case the body-identity guard cannot tell apart.
      set("lead-in\n\n#8");
      await settleProse(wrapper.element);
      await waitForProse(() => releases.length === 2, "the second call");
      // Answer B first: it is applied, #8 is linked.
      releases[1]!();
      await waitForProse(() => wrapper.findAll(".noa-ref").length === 1, "the new body's reference");
      // NOW answer A, the stale one, while the component is still mounted.
      // One macrotask so the stale answer's continuation runs BEFORE the
      // assertions (settleProse returns at once: the body is already
      // parsed) -- otherwise it only lands after the unmount.
      releases[0]!();
      await new Promise((resolve) => setTimeout(resolve, 0));
      await settleProse(wrapper.element);
      // Only #8 is linked; #7 -- which this body never spelled -- is
      // not. The stale answer must not have replaced the applied ones
      // either: a language switch re-titles from what the NEWEST scan
      // applied, and #8 keeps its own title (a stale `applied` would
      // leave #8's title untranslated, or re-translate it with #7's).
      expect(refsUnder(wrapper)).toEqual([["/issues/8", "#8", "Issue #8: Eighth"]]);
      setNoaLocale("zh-Hans");
      await settleProse(wrapper.element);
      expect(refsUnder(wrapper)[0]![2]).toBe("议题 #8：Eighth");
    } finally {
      wrapper.unmount();
      setNoaLocale("en");
    }
  });

  it("disconnects its observer on unmount", () => {
    const disconnect = vi.spyOn(MutationObserver.prototype, "disconnect");
    const { wrapper } = mountProse("lead-in\n\n#7");
    const before = disconnect.mock.calls.length;
    wrapper.unmount();
    expect(disconnect.mock.calls.length).toBeGreaterThan(before);
    disconnect.mockRestore();
  });
});
