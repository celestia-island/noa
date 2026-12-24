import { flushPromises, mount, type DOMWrapper } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { defineComponent, h, nextTick } from "vue";
import { createMemoryHistory, createRouter, type Router } from "vue-router";

import { provideActionBar } from "@celestia-island/hikari";

import { setRpcClientFactory } from "@/api/gateway";
import type { ActivityEventsResult, EventRecord } from "@/bindings";
import { installNoaI18n } from "@/i18n";
import { useSessionStore } from "@/stores/session";
import { FakeRpcHub, internalRefusal, type Responder } from "@/test/rpcFake";
import ActivityView from "./ActivityView";

// The Activity page (slice 6a) over the recording RPC fake: a thin client of
// ONE `activity.events` call per load -- no fan-out over the list endpoints,
// no client-side merge. Each row is the server's own event (time · localized
// kind · actor · title) with a deep link derived from the subject; "Load
// more" sends the page's `next` cursor and appends the older page; a failed
// older read is an inline Retry under rows that stay; an empty log is the
// empty state; a failed first read is the hard error with Retry; a kind this
// build has no string for shows its raw spelling.

const NOW_US = 1_800_000_000_000_000;

function event(id: string, kind: string, subject: string, title: string, actor = "ada"): EventRecord {
  return { id, kind, actor, subject, title, created_us: NOW_US };
}

/** The newest page: three events over three subjects, with a cursor. */
const FIRST: ActivityEventsResult = {
  events: [
    event("20000:5", "issue.created", "issue:3", "Calm skies"),
    event("20000:4", "merge_request.created", "merge_request:demo:7", "Glider", "bob"),
    event("20000:3", "comment.created", "issue:3", "Calm skies"),
  ],
  next: "20000:3",
};

/** The page behind the cursor: strictly older, and the last one. */
const OLDER: ActivityEventsResult = {
  events: [
    event("20000:2", "label.created", "label:bug", "bug", "bootstrap"),
    event("20000:1", "milestone.updated", "milestone:v1", "Version one", "bootstrap"),
  ],
  next: null,
};

function makeRouter(): Router {
  return createRouter({
    history: createMemoryHistory(),
    routes: [
      { path: "/activity", component: { render: () => null } },
      // Every link a row renders resolves, so an href assertion reads the
      // real route and not a catch-all.
      { path: "/projects/:project/merge-requests/:number", component: { render: () => null } },
      { path: "/merge-requests/:number", component: { render: () => null } },
      { path: "/issues/:number", component: { render: () => null } },
      { path: "/labels", component: { render: () => null } },
      { path: "/milestones", component: { render: () => null } },
      { path: "/users", component: { render: () => null } },
    ],
  });
}

async function settle(times = 4): Promise<void> {
  for (let index = 0; index < times; index += 1) {
    await flushPromises();
    await nextTick();
  }
}

/** What the row helpers read: the mounted host or any wrapper inside it. */
interface Queryable {
  findAll: (selector: string) => DOMWrapper<Element>[];
  find: (selector: string) => DOMWrapper<Element>;
  text: () => string;
}

async function mountPage(path = "/activity") {
  const pageRouter = makeRouter();
  await pageRouter.push(path);
  await pageRouter.isReady();
  const pinia = createPinia();
  setActivePinia(pinia);
  useSessionStore().identity = { name: "ada", role: "operator" };
  const Host = defineComponent({
    setup() {
      const bar = provideActionBar();
      return () => (
        <div>
          <div class="test-actions">{bar.actions.value.flatMap((render) => render())}</div>
          {h(ActivityView)}
        </div>
      );
    },
  });
  const wrapper = mount(Host, {
    global: { plugins: [pinia, pageRouter], stubs: { teleport: true } },
  });
  await settle(4);
  return { wrapper, router: pageRouter };
}

/** A promise the test resolves by hand (a responder that stays in flight). */
function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

/** The composed sentence rows, in display order. */
function rows(wrapper: Queryable): DOMWrapper<Element>[] {
  return wrapper.findAll(".noa-activity-row");
}

function subjects(wrapper: Queryable): DOMWrapper<Element>[] {
  return wrapper.findAll(".noa-activity-subject");
}

function button(wrapper: Queryable, label: string): DOMWrapper<Element> | undefined {
  return wrapper.findAll("button").find((candidate) => candidate.text() === label);
}

/** The pager's state attribute, or undefined when it is not rendered. */
function pagerState(wrapper: Queryable): string | undefined {
  const pager = wrapper.find(".hk-load-more");
  return pager.exists() ? pager.attributes("data-state") : undefined;
}

/** Open the header filter slot's HkFilterBar popover (the trigger is the
 *  filter bar's own button, the first button in its wrapper). */
async function openFilters(wrapper: Queryable): Promise<void> {
  const trigger = wrapper.find(".test-actions .hk-filter-bar-popover > button");
  expect(trigger.exists(), "filter trigger mounted").toBe(true);
  await trigger.trigger("click");
  await settle(2);
}

/** Pick one kind group by its option label in the open filter panel. */
async function pickGroup(wrapper: Queryable, label: string): Promise<void> {
  const field = wrapper
    .findAll(".hk-filter-bar-panel .hk-select-wrapper")
    .find((candidate) => candidate.find(".hk-select-label").text() === "Kind group");
  expect(field, "kind group select mounted").toBeTruthy();
  await field!.find(".hk-select-trigger").trigger("click");
  await settle(2);
  const option = [...field!.element.querySelectorAll<HTMLElement>(".hk-select-option")].find(
    (el) => el.textContent?.trim() === label,
  );
  expect(option, `group option "${label}" mounted`).toBeTruthy();
  option!.dispatchEvent(new MouseEvent("click", { bubbles: true }));
  await settle(2);
}

/** Type an actor name into the open filter panel's input. */
async function setActor(wrapper: Queryable, value: string): Promise<void> {
  const input = wrapper.find(".hk-filter-bar-panel input.hk-input-element");
  expect(input.exists(), "actor input mounted").toBe(true);
  await input.setValue(value);
  await settle(2);
}

/** Commit the open filter panel's pair through its Apply button. */
async function applyFilterBar(wrapper: Queryable): Promise<void> {
  const apply = wrapper
    .findAll(".hk-filter-bar-footer button")
    .find((candidate) => candidate.text() === "Apply");
  expect(apply, "Apply button mounted").toBeTruthy();
  await apply!.trigger("click");
  await settle(4);
}

describe("activity page", () => {
  let hub: FakeRpcHub;

  beforeEach(() => {
    installNoaI18n();
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.localStorage.setItem("noa.server_token", "test-token");
    hub = new FakeRpcHub();
    setRpcClientFactory(hub.factory);
  });

  it("issues one activity.events with the default params and renders each row from the answer", async () => {
    hub.respond = (call) => (call.method === "activity.events" ? FIRST : []);
    const { wrapper } = await mountPage();
    try {
      // One call, no members: the server's default page, the newest rows.
      expect(hub.calls()).toEqual([{ method: "activity.events", params: {} }]);

      const lines = rows(wrapper);
      expect(lines).toHaveLength(3);
      // time · kind · actor · title: the kind is localized, the actor and the
      // title are the server's own.
      expect(lines[0]!.text()).toContain("Issue opened");
      expect(lines[0]!.text()).toContain("ada");
      expect(lines[0]!.text()).toContain("Calm skies");
      expect(lines[1]!.text()).toContain("Merge request opened");
      expect(lines[1]!.text()).toContain("bob");
      expect(lines[1]!.text()).toContain("Glider");
      expect(lines[2]!.text()).toContain("Comment posted");
      // The cursor is on offer: hikari's bottom indicator, idle.
      expect(pagerState(wrapper)).toBe("idle");
    } finally {
      wrapper.unmount();
    }
  });

  it("deep-links each subject to its page and leaves an unknown one unlinked", async () => {
    hub.respond = (call) =>
      call.method === "activity.events"
        ? {
            events: [
              event("20000:9", "label.created", "label:bug", "bug"),
              event("20000:8", "milestone.updated", "milestone:v1", "Version one"),
              event("20000:7", "user.deleted", "user:dana", "dana"),
              event("20000:6", "merge_request.created", "merge_request::9", "Bare"),
              event("20000:5", "issue.closed", "issue:12", "Twelve"),
              event("20000:4", "review.submitted", "widget:5", "No door"),
              event("20000:3", "comment.created", "issue:x", "Not a number"),
            ],
            next: null,
          }
        : [];
    const { wrapper } = await mountPage();
    try {
      expect(rows(wrapper)).toHaveLength(7);
      const links = subjects(wrapper);
      expect(links.map((link) => link.attributes("href"))).toEqual([
        "/labels",
        "/milestones",
        "/users",
        // An empty repo is the bare route, like the request lists.
        "/merge-requests/9",
        "/issues/12",
        // A subject this build does not know, and a malformed one, are text.
        undefined,
        undefined,
      ]);
      expect(links[5]!.element.tagName).toBe("SPAN");
      expect(links[6]!.element.tagName).toBe("SPAN");
      expect(links[5]!.text()).toBe("No door");
      // Nothing older: the indicator says so, carrying the row count.
      expect(pagerState(wrapper)).toBe("end");
    } finally {
      wrapper.unmount();
    }
  });

  it("shows a kind it has no string for as its raw spelling", async () => {
    hub.respond = (call) =>
      call.method === "activity.events"
        ? { events: [event("20000:2", "repo.registered", "repo:demo", "demo")], next: null }
        : [];
    const { wrapper } = await mountPage();
    try {
      const line = rows(wrapper)[0]!;
      expect(line.find(".noa-activity-kind").text()).toBe("repo.registered");
    } finally {
      wrapper.unmount();
    }
  });

  it("names an edited merge request by its own kind and deep-links it", async () => {
    // Slice 7d: prs.update appends merge_request.updated on the request's
    // subject; the row carries the kind's own label and links to the request.
    hub.respond = (call) =>
      call.method === "activity.events"
        ? {
            events: [
              event("20000:6", "merge_request.updated", "merge_request:demo:7", "Add the feature", "ada"),
              event("20000:5", "issue.updated", "issue:3", "Calm skies", "ada"),
            ],
            next: null,
          }
        : [];
    const { wrapper } = await mountPage();
    try {
      const lines = rows(wrapper);
      expect(lines).toHaveLength(2);
      expect(lines[0]!.find(".noa-activity-kind").text()).toBe("Merge request edited");
      expect(lines[0]!.text()).toContain("ada");
      expect(lines[0]!.text()).toContain("Add the feature");
      // A subject naming its repo deep-links into the project-scoped route.
      expect(subjects(wrapper)[0]!.attributes("href")).toBe("/projects/demo/merge-requests/7");
      // The issue edit keeps its own label: the two kinds are distinct rows.
      expect(lines[1]!.find(".noa-activity-kind").text()).toBe("Issue edited");
    } finally {
      wrapper.unmount();
    }
  });

  it("loads the older page on request, sending the cursor and appending behind the newest rows", async () => {
    const responder: Responder = (call) => {
      if (call.method !== "activity.events") return [];
      const params = call.params as { before?: string };
      return params.before ? OLDER : FIRST;
    };
    hub.respond = responder;
    const { wrapper } = await mountPage();
    try {
      expect(rows(wrapper)).toHaveLength(3);
      expect(pagerState(wrapper)).toBe("idle");

      await button(wrapper, "Load more")!.trigger("click");
      await settle(4);
      // Only the cursor rides: the server's default page sizes both pages.
      expect(hub.calls("activity.events").map((call) => call.params)).toEqual([{}, { before: "20000:3" }]);

      const lines = rows(wrapper);
      expect(lines).toHaveLength(5);
      // Appended BEHIND the newest rows, in the order the server sent them.
      expect(lines[2]!.text()).toContain("Calm skies");
      expect(lines[3]!.text()).toContain("Label created");
      expect(lines[3]!.text()).toContain("bootstrap");
      expect(lines[3]!.text()).toContain("bug");
      expect(lines[4]!.text()).toContain("Milestone updated");
      expect(lines[4]!.text()).toContain("Version one");
      // The last page's null cursor ends the walk: no further button.
      expect(pagerState(wrapper)).toBe("end");
      expect(button(wrapper, "Load more")).toBeUndefined();
    } finally {
      wrapper.unmount();
    }
  });

  it("keeps the rows on screen when the older read fails, and retries in place", async () => {
    let olderAttempts = 0;
    const responder: Responder = (call) => {
      if (call.method !== "activity.events") return [];
      if (!(call.params as { before?: string }).before) return FIRST;
      olderAttempts += 1;
      if (olderAttempts === 1) throw internalRefusal("activity.events");
      return OLDER;
    };
    hub.respond = responder;
    const { wrapper } = await mountPage();
    try {
      await button(wrapper, "Load more")!.trigger("click");
      await settle(4);
      // The three rows the reader had are still there, with the readable
      // error and a Retry beside them -- never a wiped feed.
      expect(rows(wrapper)).toHaveLength(3);
      const alert = wrapper.find("[role='alert']");
      expect(alert.exists()).toBe(true);
      expect(alert.text()).toContain("Server error");
      expect(alert.text()).toContain("The server reported an error while handling this request.");
      expect(pagerState(wrapper)).toBeUndefined();

      await button(wrapper, "Retry")!.trigger("click");
      await settle(4);
      // The retry asks the same cursor again, and the rows append.
      expect(hub.calls("activity.events").map((call) => call.params)).toEqual([
        {},
        { before: "20000:3" },
        { before: "20000:3" },
      ]);
      expect(rows(wrapper)).toHaveLength(5);
      expect(wrapper.find("[role='alert']").exists()).toBe(false);
      expect(pagerState(wrapper)).toBe("end");
    } finally {
      wrapper.unmount();
    }
  });

  it("drops the appended older pages when a poll moves the head cursor, so no gap opens", async () => {
    // 61 events: the head page is e61..e2 with next e2; the older page is
    // [e1] (next null) -> the walk is complete. A new event e62 then lands:
    // the head becomes e62..e3 with next e3 — the appended [e1] followed
    // the OLD head, so it must be dropped instead of leaving e2 out.
    let live = false;
    const ev = (n: number): EventRecord => event("20000:" + n, "issue.created", "issue:3", "e" + n);
    const pageOf = (from: number, to: number, next: string | null): ActivityEventsResult => {
      const events: EventRecord[] = [];
      for (let n = from; n >= to; n -= 1) events.push(ev(n));
      return { events, next };
    };
    const responder: Responder = (call) => {
      if (call.method !== "activity.events") return [];
      const before = (call.params as { before?: string }).before;
      if (before === "20000:3") return pageOf(2, 1, null);
      if (before) return pageOf(1, 1, null);
      return live ? pageOf(62, 3, "20000:3") : pageOf(61, 2, "20000:2");
    };
    hub.respond = responder;
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const { wrapper } = await mountPage();
    try {
      expect(rows(wrapper)).toHaveLength(60);
      await button(wrapper, "Load more")!.trigger("click");
      await settle(4);
      expect(rows(wrapper)).toHaveLength(61);
      // The poll lands a new head with a DIFFERENT next cursor.
      live = true;
      await vi.advanceTimersByTimeAsync(30_000);
      await settle(6);
      // The appended page is dropped (it followed the old head): the new
      // head alone (e62..e3) is shown and the pager is IDLE with the new
      // cursor -- it does not claim the end of the log, and reading on from
      // the new cursor still reaches e2 and e1 (no gap).
      expect(rows(wrapper)).toHaveLength(60);
      expect(subjects(wrapper).map((cell) => cell.text())).not.toContain("e1");
      expect(pagerState(wrapper)).toBe("idle");
      await button(wrapper, "Load more")!.trigger("click");
      await settle(4);
      expect(hub.calls("activity.events").at(-1)!.params).toEqual({ before: "20000:3" });
      const seen = subjects(wrapper).map((cell) => cell.text());
      expect(rows(wrapper)).toHaveLength(62);
      expect(seen).toContain("e2");
      expect(seen).toContain("e1");
    } finally {
      wrapper.unmount();
      vi.useRealTimers();
    }
  });

  it("lets a failed older read reload from the top when its cursor is gone", async () => {
    let headCalls = 0;
    const responder: Responder = (call) => {
      if (call.method !== "activity.events") return [];
      const before = (call.params as { before?: string }).before;
      if (before) throw internalRefusal("activity.events");
      headCalls += 1;
      return FIRST;
    };
    hub.respond = responder;
    const { wrapper } = await mountPage();
    try {
      await button(wrapper, "Load more")!.trigger("click");
      await settle(4);
      expect(rows(wrapper)).toHaveLength(3);
      expect(headCalls).toBe(1);
      const reload = button(wrapper, "Reload");
      expect(reload).toBeTruthy();
      await reload!.trigger("click");
      await settle(4);
      // The head is read again from the top and the inline error is gone.
      expect(headCalls).toBe(2);
      expect(wrapper.find(".noa-activity-older").exists()).toBe(false);
      expect(rows(wrapper)).toHaveLength(3);
    } finally {
      wrapper.unmount();
    }
  });

  it("shows the empty state when the log is empty, with no pager", async () => {
    hub.respond = (call) => (call.method === "activity.events" ? { events: [], next: null } : []);
    const { wrapper } = await mountPage();
    try {
      expect(hub.count("activity.events")).toBe(1);
      expect(rows(wrapper)).toHaveLength(0);
      expect(wrapper.text()).toContain("No activity yet");
      expect(wrapper.text()).toContain(
        "Merge requests, reviews, comments, issues, labels, milestones and account changes on this server will appear here.",
      );
      expect(pagerState(wrapper)).toBeUndefined();
      // The plain copy belongs to a truly empty log, not to a filtered one.
      expect(wrapper.text()).not.toContain("No events match these filters");
      expect(button(wrapper, "Clear filters")).toBeUndefined();
    } finally {
      wrapper.unmount();
    }
  });

  it("answers a failed first read with the hard error and Retry reloads the page", async () => {
    let attempts = 0;
    const responder: Responder = (call) => {
      if (call.method !== "activity.events") return [];
      attempts += 1;
      if (attempts === 1) throw internalRefusal("activity.events");
      return FIRST;
    };
    hub.respond = responder;
    const { wrapper } = await mountPage();
    try {
      expect(hub.count("activity.events")).toBe(1);
      expect(rows(wrapper)).toHaveLength(0);
      expect(wrapper.text()).toContain("Server error");
      expect(wrapper.text()).toContain("The server reported an error while handling this request.");
      expect(wrapper.text()).toContain("Activity");

      await button(wrapper, "Retry")!.trigger("click");
      await settle(4);
      expect(hub.calls("activity.events").map((call) => call.params)).toEqual([{}, {}]);
      expect(rows(wrapper)).toHaveLength(3);
      expect(wrapper.text()).not.toContain("Server error");
    } finally {
      wrapper.unmount();
    }
  });

  it("applies the kind group and actor pair, sending kinds and actor and carrying them in the URL", async () => {
    hub.respond = (call) => {
      if (call.method !== "activity.events") return [];
      const params = call.params as { actor?: string; kinds?: string[] };
      if (params.actor) {
        return {
          events: [event("20000:6", "issue.created", "issue:4", "Filtered", "bob")],
          next: null,
        };
      }
      if (params.kinds) {
        return {
          events: [event("20000:7", "issue.closed", "issue:3", "Filtered issue")],
          next: null,
        };
      }
      return FIRST;
    };
    const { wrapper, router } = await mountPage();
    try {
      expect(hub.calls("activity.events").map((call) => call.params)).toEqual([{}]);
      expect(wrapper.find(".test-actions .hk-filter-bar").exists()).toBe(true);

      await openFilters(wrapper);
      await pickGroup(wrapper, "Issues");
      await setActor(wrapper, "bob");
      // Fields commit as a pair: neither the pick nor the keystroke refetches.
      expect(hub.count("activity.events")).toBe(1);
      await applyFilterBar(wrapper);

      // Both members ride the call and the URL; the feed reloads from the top.
      expect(router.currentRoute.value.query).toEqual({ group: "issues", actor: "bob" });
      expect(hub.calls("activity.events").at(-1)!.params).toEqual({
        kinds: ["issue.created", "issue.updated", "issue.closed", "issue.reopened"],
        actor: "bob",
      });
      expect(rows(wrapper)).toHaveLength(1);
      expect(rows(wrapper)[0]!.text()).toContain("Filtered");
      expect(wrapper.find(".test-actions .hk-filter-bar-count").text()).toBe("2");
    } finally {
      wrapper.unmount();
    }
  });

  it("commits the filter pair on Enter in the actor input", async () => {
    hub.respond = (call) => (call.method === "activity.events" ? FIRST : []);
    const { wrapper, router } = await mountPage();
    try {
      await openFilters(wrapper);
      await pickGroup(wrapper, "Reviews & comments");
      await setActor(wrapper, "carol");
      await wrapper
        .find(".hk-filter-bar-panel input.hk-input-element")
        .trigger("keydown", { key: "Enter" });
      await settle(4);
      expect(router.currentRoute.value.query).toEqual({ group: "reviews", actor: "carol" });
      expect(hub.calls("activity.events").at(-1)!.params).toEqual({
        kinds: [
          "review.submitted",
          "comment.created",
          "thread.created",
          "thread.replied",
          "thread.resolved",
          "thread.reopened",
        ],
        actor: "carol",
      });
    } finally {
      wrapper.unmount();
    }
  });

  it("reads ?group= and ?actor= on mount as a shareable filtered link", async () => {
    hub.respond = (call) => (call.method === "activity.events" ? FIRST : []);
    const { wrapper } = await mountPage("/activity?group=labels-milestones&actor=%20bob%20");
    try {
      expect(hub.calls("activity.events").map((call) => call.params)).toEqual([
        {
          kinds: [
            "label.created",
            "label.deleted",
            "milestone.created",
            "milestone.updated",
            "milestone.deleted",
          ],
          actor: "bob",
        },
      ]);
      expect(wrapper.find(".test-actions .hk-filter-bar-count").text()).toBe("2");
      // The controls follow the URL: the select shows the group and the
      // actor input holds the trimmed name.
      await openFilters(wrapper);
      expect(wrapper.find(".hk-filter-bar-panel .hk-select-value").text()).toBe(
        "Labels & milestones",
      );
      expect(
        (wrapper.find(".hk-filter-bar-panel input.hk-input-element").element as HTMLInputElement)
          .value,
      ).toBe("bob");
    } finally {
      wrapper.unmount();
    }
  });

  it("treats an unknown ?group= as All and a blank ?actor= as no filter", async () => {
    hub.respond = (call) => (call.method === "activity.events" ? FIRST : []);
    const { wrapper } = await mountPage("/activity?group=widgets&actor=%20%20");
    try {
      expect(hub.calls("activity.events").map((call) => call.params)).toEqual([{}]);
      expect(wrapper.find(".test-actions .hk-filter-bar-count").exists()).toBe(false);
    } finally {
      wrapper.unmount();
    }
  });

  it("reloads from the top when the filter changes and drops the appended older pages", async () => {
    const responder: Responder = (call) => {
      if (call.method !== "activity.events") return [];
      const params = call.params as { before?: string; kinds?: string[] };
      if (params.kinds?.includes("label.created")) {
        return { events: [event("20000:9", "label.created", "label:triage", "triage")], next: null };
      }
      return params.before ? OLDER : FIRST;
    };
    hub.respond = responder;
    const { wrapper, router } = await mountPage();
    try {
      expect(rows(wrapper)).toHaveLength(3);
      await button(wrapper, "Load more")!.trigger("click");
      await settle(4);
      expect(rows(wrapper)).toHaveLength(5);
      expect(pagerState(wrapper)).toBe("end");

      await openFilters(wrapper);
      await pickGroup(wrapper, "Labels & milestones");
      await applyFilterBar(wrapper);

      expect(router.currentRoute.value.query).toEqual({ group: "labels-milestones" });
      expect(hub.calls("activity.events").map((call) => call.params)).toEqual([
        {},
        { before: "20000:3" },
        {
          kinds: [
            "label.created",
            "label.deleted",
            "milestone.created",
            "milestone.updated",
            "milestone.deleted",
          ],
        },
      ]);
      // The older pages that followed the unfiltered head are gone: only the
      // filtered page is on screen.
      expect(rows(wrapper)).toHaveLength(1);
      expect(rows(wrapper)[0]!.text()).toContain("Label created");
      expect(rows(wrapper)[0]!.text()).toContain("triage");
      expect(wrapper.text()).not.toContain("Version one");
      expect(pagerState(wrapper)).toBe("end");
    } finally {
      wrapper.unmount();
    }
  });

  it("sends the same filters with the older page and appends the matching rows", async () => {
    const filteredFirst: ActivityEventsResult = {
      events: [
        event("20000:9", "issue.created", "issue:4", "Four"),
        event("20000:8", "issue.closed", "issue:3", "Three"),
      ],
      next: "20000:8",
    };
    const filteredOlder: ActivityEventsResult = {
      events: [event("20000:7", "issue.closed", "issue:2", "Two")],
      next: null,
    };
    hub.respond = (call) => {
      if (call.method !== "activity.events") return [];
      const params = call.params as { before?: string };
      return params.before ? filteredOlder : filteredFirst;
    };
    const { wrapper } = await mountPage("/activity?group=issues&actor=ada");
    try {
      expect(rows(wrapper)).toHaveLength(2);
      expect(pagerState(wrapper)).toBe("idle");
      await button(wrapper, "Load more")!.trigger("click");
      await settle(4);
      expect(hub.calls("activity.events").map((call) => call.params)).toEqual([
        {
          kinds: ["issue.created", "issue.updated", "issue.closed", "issue.reopened"],
          actor: "ada",
        },
        {
          before: "20000:8",
          kinds: ["issue.created", "issue.updated", "issue.closed", "issue.reopened"],
          actor: "ada",
        },
      ]);
      expect(rows(wrapper)).toHaveLength(3);
      expect(rows(wrapper)[2]!.text()).toContain("Two");
      expect(pagerState(wrapper)).toBe("end");
    } finally {
      wrapper.unmount();
    }
  });

  it("drops an older read that answers after a filter change, even when the head cursor is unchanged", async () => {
    const pending = deferred<ActivityEventsResult>();
    const filteredHead: ActivityEventsResult = {
      events: [event("20000:9", "issue.created", "issue:4", "Filtered four")],
      // Same cursor as the unfiltered head: the head-cursor guard alone
      // would let the pending unfiltered page append to the new feed.
      next: "20000:3",
    };
    hub.respond = (call) => {
      if (call.method !== "activity.events") return [];
      const params = call.params as { before?: string; kinds?: string[] };
      if (params.kinds) return filteredHead;
      if (params.before) return pending.promise;
      return FIRST;
    };
    const { wrapper } = await mountPage();
    try {
      expect(rows(wrapper)).toHaveLength(3);
      await button(wrapper, "Load more")!.trigger("click");
      await settle(2);
      // The unfiltered older read is in flight when the filter changes.
      await openFilters(wrapper);
      await pickGroup(wrapper, "Issues");
      await applyFilterBar(wrapper);
      expect(rows(wrapper)).toHaveLength(1);
      expect(rows(wrapper)[0]!.text()).toContain("Filtered four");
      // The new feed's pager is usable IMMEDIATELY: the abandoned unfiltered
      // read no longer owns the loading flag while it is still in flight.
      expect(pagerState(wrapper)).toBe("idle");

      // The stale page lands after the change: dropped, never appended.
      pending.resolve(OLDER);
      await settle(4);
      expect(rows(wrapper)).toHaveLength(1);
      expect(rows(wrapper)[0]!.text()).toContain("Filtered four");
      expect(pagerState(wrapper)).toBe("idle");
      // Reading on after the change still sends the filter.
      expect(hub.calls("activity.events").at(-1)!.params).toEqual({
        kinds: ["issue.created", "issue.updated", "issue.closed", "issue.reopened"],
      });
    } finally {
      wrapper.unmount();
    }
  });

  it("shows the filtered-empty copy with Clear filters and resets the URL and feed", async () => {
    hub.respond = (call) => {
      if (call.method !== "activity.events") return [];
      const params = call.params as { actor?: string };
      return params.actor ? { events: [], next: null } : FIRST;
    };
    const { wrapper, router } = await mountPage("/activity?actor=ghost");
    try {
      expect(rows(wrapper)).toHaveLength(0);
      expect(wrapper.text()).toContain("No events match these filters");
      expect(wrapper.text()).toContain(
        "Try a different kind group or clear the actor filter to see more of the log.",
      );
      expect(wrapper.text()).not.toContain("No activity yet");

      const clear = button(wrapper, "Clear filters");
      expect(clear, "Clear filters action in the empty state").toBeDefined();
      await clear!.trigger("click");
      await settle(4);
      expect(router.currentRoute.value.query).toEqual({});
      expect(hub.calls("activity.events").at(-1)!.params).toEqual({});
      expect(rows(wrapper)).toHaveLength(3);
      expect(wrapper.text()).not.toContain("No events match these filters");
      expect(wrapper.text()).toContain("Calm skies");
    } finally {
      wrapper.unmount();
    }
  });

  it("maps every kind group to its kinds and All to no filter", async () => {
    // The whole group table: each option commits its own kinds array, and
    // All commits no kinds at all (the query is empty again).
    const cases: Array<[string, string | null, string[] | null]> = [
      ["Merge requests", "merge-requests", ["merge_request.created", "merge_request.updated", "merge_request.merged", "merge_request.closed"]],
      [
        "Reviews & comments",
        "reviews",
        [
          "review.submitted",
          "comment.created",
          "thread.created",
          "thread.replied",
          "thread.resolved",
          "thread.reopened",
        ],
      ],
      ["Issues", "issues", ["issue.created", "issue.updated", "issue.closed", "issue.reopened"]],
      ["Labels & milestones", "labels-milestones", ["label.created", "label.deleted", "milestone.created", "milestone.updated", "milestone.deleted"]],
      ["People", "people", ["assignee.set", "reviewers.set", "user.created", "user.deleted"]],
      ["All", null, null],
    ];
    for (const [label, group, kinds] of cases) {
      hub.respond = (call) => (call.method === "activity.events" ? FIRST : []);
      const { wrapper, router } = await mountPage("/activity?group=issues&actor=bob");
      try {
        await openFilters(wrapper);
        await pickGroup(wrapper, label);
        await applyFilterBar(wrapper);
        const params = hub.calls("activity.events").at(-1)!.params as Record<string, unknown>;
        expect(params["actor"], label).toBe("bob");
        if (kinds === null) {
          expect(params["kinds"], label).toBeUndefined();
        } else {
          expect(params["kinds"], label).toEqual(kinds);
        }
        const query = router.currentRoute.value.query as Record<string, unknown>;
        expect(query["group"] ?? null, label).toBe(group);
      } finally {
        wrapper.unmount();
      }
    }
  });

  it("keeps the filters on the poll cadence", async () => {
    hub.respond = (call) => (call.method === "activity.events" ? FIRST : []);
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const { wrapper } = await mountPage("/activity?group=reviews&actor=bob");
    try {
      const filtered = {
        kinds: [
          "review.submitted",
          "comment.created",
          "thread.created",
          "thread.replied",
          "thread.resolved",
          "thread.reopened",
        ],
        actor: "bob",
      };
      expect(hub.calls("activity.events").map((call) => call.params)).toEqual([filtered]);
      await vi.advanceTimersByTimeAsync(30_000);
      await settle(6);
      expect(hub.calls("activity.events").map((call) => call.params)).toEqual([
        filtered,
        filtered,
      ]);
    } finally {
      wrapper.unmount();
      vi.useRealTimers();
    }
  });
});
