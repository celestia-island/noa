import { mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { gateway, setRpcClientFactory } from "./api/gateway";
import { GatewayError } from "./api/types";
import { useAsyncData } from "./composables/useAsyncData";
import { PageState } from "./components/PageState";
import { interpolate, normalizeLocale, useRelativeTime } from "./i18n";
import { useSessionStore } from "./stores/session";
import { navGroupsFor } from "./app/navigation";
import { FakeRpcHub, guardRefusal, sequenced, unauthorizedLane } from "@/test/rpcFake";

// Unit pins for the seams the views rely on. Each one exists because a
// mutation survived the page tests: a probe here goes red on exactly the
// regression it names. (The gateway adapter's own pins — method names and
// params, envelopes, the error mapping, the 401 hook — live beside it in
// api/gateway.test.ts.)

const HEALTH = { status: "ok", service: "noa-server" };

describe("session connect flow", () => {
  let hub: FakeRpcHub;

  beforeEach(() => {
    setActivePinia(createPinia());
    window.localStorage.removeItem("noa.server_token");
    hub = new FakeRpcHub();
    setRpcClientFactory(hub.factory);
  });

  afterEach(() => {
    void gateway.disconnect();
  });

  it("stays unconfigured when the server rejects the token", async () => {
    hub.respond = () => {
      throw unauthorizedLane("system.health");
    };
    const session = useSessionStore();
    expect(session.configured).toBe(false);
    expect(await session.connect("http://noa.test", "wrong")).toBe(false);
    expect(session.configured).toBe(false);
    expect(session.state).toBe("disconnected");
    expect(window.localStorage.getItem("noa.server_token")).toBeNull();
    // The refused pair keeps no client behind: the one that dialled it is dropped.
    expect(gateway.client()).toBeNull();
    expect(hub.latest.disconnectCalls).toBe(1);
  });

  it("becomes configured only after the server accepts the token", async () => {
    hub.respond = () => HEALTH;
    const session = useSessionStore();
    expect(await session.connect("http://noa.test", "right")).toBe(true);
    expect(session.configured).toBe(true);
    expect(session.state).toBe("connected");
    // One client for the accepted pair, built with the token getter that
    // reads the stored credential, probed over system.health.
    expect(hub.clients).toHaveLength(1);
    expect(hub.latest.constructedWith.baseUrl).toBe("http://noa.test");
    expect(hub.latest.constructedWith.getToken()).toBe("right");
    expect(hub.latest.calls).toEqual([{ method: "system.health", params: {} }]);
  });

  it("keeps a working session when a later apply is refused (401 hook armed)", async () => {
    hub.respond = sequenced([HEALTH, unauthorizedLane("system.health"), HEALTH]);
    const session = useSessionStore();
    const unregister = session.watchUnauthorized();
    try {
      await session.connect("http://noa.test", "right");
      // The refused re-apply points at ANOTHER address with ANOTHER token: both
      // must be rolled back, and the session must read connected again.
      expect(await session.connect("http://other.test", "typo")).toBe(false);
      expect(session.configured).toBe(true);
      expect(session.state).toBe("connected");
      expect(session.serverUrl).toBe("http://noa.test");
      expect(window.localStorage.getItem("noa.server_token")).toBe("right");
      expect(window.localStorage.getItem("noa.server_base_url")).toBe("http://noa.test");
      // Three clients — accepted, refused, restored — each bound to its own pair.
      expect(hub.clients.map((client) => client.constructedWith.baseUrl)).toEqual([
        "http://noa.test",
        "http://other.test",
        "http://noa.test",
      ]);
    } finally {
      unregister();
    }
  });

  it("stays unconfigured for the whole probe, not just at its end", async () => {
    // A slow server: the connect card must stay mounted until the verdict.
    let release!: (value: unknown) => void;
    hub.respond = () => new Promise((resolve) => {
      release = resolve;
    });
    const session = useSessionStore();
    const pending = session.connect("http://noa.test", "maybe");
    await Promise.resolve();
    expect(session.configured).toBe(false);
    release(HEALTH);
    expect(await pending).toBe(true);
    expect(session.configured).toBe(true);
  });

  it("lets the client's lifecycle drive the light once the server accepted the credential", async () => {
    hub.respond = () => HEALTH;
    const session = useSessionStore();
    const unregister = session.watchUnauthorized();
    try {
      await session.connect("http://noa.test", "right");
      hub.latest.emit({ state: "reconnecting", retryIn: 2, transportTier: "poll" });
      expect(session.state).toBe("reconnecting");
      expect(session.transportTier).toBe("poll");
      hub.latest.emit({ state: "connected", transportTier: "ws" });
      expect(session.state).toBe("connected");
      expect(session.transportTier).toBe("ws");
      hub.latest.emit({ state: "failed" });
      expect(session.state).toBe("disconnected");
    } finally {
      unregister();
    }
  });

  it("never wears the client's green light while the credential is unproven", async () => {
    // The probe is still pending: the client already dialed (its poll tier
    // reports `connected` on the anonymous health probe), the session must
    // still read `connecting` — not the end state, the state DURING.
    let release!: (value: unknown) => void;
    hub.respond = () => new Promise((resolve) => { release = resolve; });
    const session = useSessionStore();
    const unregister = session.watchUnauthorized();
    try {
      const pending = session.connect("http://noa.test", "maybe");
      await Promise.resolve();
      await Promise.resolve();
      expect(hub.clients).toHaveLength(1);
      expect(session.state).toBe("connecting");
      release(HEALTH);
      expect(await pending).toBe(true);
      expect(session.state).toBe("connected");
    } finally {
      unregister();
    }
  });

  it("re-dials the SAME address when the token changes", async () => {
    hub.respond = () => HEALTH;
    const session = useSessionStore();
    const unregister = session.watchUnauthorized();
    try {
      await session.connect("http://noa.test", "right");
      expect(hub.clients).toHaveLength(1);
      await session.connect("http://noa.test", "rotated");
      // A new credential is a new client even on an unchanged address: the
      // old one still holds the old token getter.
      expect(hub.clients).toHaveLength(2);
      expect(hub.latest.constructedWith.getToken?.()).toBe("rotated");
      expect(hub.clients[0]!.disconnectCalls).toBe(1);
    } finally {
      unregister();
    }
  });

  it("ignores the client's green light while the credential is unproven", async () => {
    hub.respond = () => {
      throw unauthorizedLane("system.health");
    };
    const session = useSessionStore();
    const unregister = session.watchUnauthorized();
    try {
      expect(await session.connect("http://noa.test", "wrong")).toBe(false);
      // The client did report `connected` while dialling (a poll tier comes
      // up on the unauthenticated health probe)…
      expect(hub.clients).toHaveLength(1);
      expect(hub.clients[0]!.connectCalls).toBe(1);
      // …and the session never wore it.
      expect(session.state).toBe("disconnected");
      expect(session.configured).toBe(false);
    } finally {
      unregister();
    }
  });

  it("forgets the token: drops the client and returns to idle", async () => {
    hub.respond = () => HEALTH;
    const session = useSessionStore();
    await session.connect("http://noa.test", "right");
    expect(gateway.client()).toBe(hub.latest);
    session.forgetToken();
    expect(gateway.client()).toBeNull();
    expect(hub.latest.disconnectCalls).toBe(1);
    expect(session.state).toBe("idle");
    expect(session.configured).toBe(false);
    expect(window.localStorage.getItem("noa.server_token")).toBeNull();
  });

  it("drops the previous identity on a credential switch", async () => {
    let identity: unknown = { name: "alice", role: "admin" };
    hub.respond = (call) => {
      if (call.method === "me") {
        if (identity === null) throw guardRefusal("me");
        return identity;
      }
      return HEALTH;
    };
    const session = useSessionStore();
    expect(await session.connect("http://noa.test", "alice")).toBe(true);
    await session.loadIdentity();
    expect(session.identity).toEqual({ name: "alice", role: "admin" });
    // Another server, another token: the identity the previous credential
    // earned is gone at once, before the new `me` even answers.
    identity = null;
    expect(await session.connect("http://other.test", "bob")).toBe(true);
    expect(session.identity).toBeNull();
    // A refused `me` leaves it gone -- and an unknown identity hides no
    // admin row (the server still enforces the role).
    await session.loadIdentity();
    expect(session.identity).toBeNull();
    expect(navGroupsFor(session.identity?.role ?? null).some((group) => group.id === "access")).toBe(true);
  });
});

describe("useAsyncData", () => {
  it("lets only the newest read write; a superseded one clears no flag", async () => {
    const pending: Array<{ resolve: (value: string) => void; reject: (error: unknown) => void }> = [];
    const lane = useAsyncData(
      () => new Promise<string>((resolve, reject) => { pending.push({ resolve, reject }); }),
      { immediate: false },
    );
    const first = lane.reload();
    const second = lane.reload();
    expect(lane.loading.value).toBe(true);
    // The first read answers while the second is still in flight: it owns
    // neither the data nor the loading flag.
    pending[0]!.resolve("old");
    await first;
    expect(lane.data.value).toBeNull();
    expect(lane.loading.value).toBe(true);
    expect(lane.settled.value).toBe(false);
    pending[1]!.resolve("new");
    await second;
    expect(lane.data.value).toBe("new");
    expect(lane.loading.value).toBe(false);
    expect(lane.settled.value).toBe(true);
    // A superseded FAILURE writes no error either.
    const third = lane.reload();
    const fourth = lane.reload();
    pending[2]!.reject(new Error("late"));
    await third;
    expect(lane.error.value).toBeNull();
    expect(lane.data.value).toBe("new");
    expect(lane.loading.value).toBe(true);
    pending[3]!.resolve("newer");
    await fourth;
    expect(lane.data.value).toBe("newer");
    expect(lane.loading.value).toBe(false);
  });
});

describe("PageState", () => {
  it("renders the loading state, not the slot, while loading", () => {
    const wrapper = mount(PageState, {
      props: { loading: true },
      slots: { default: () => <p class="content">content</p> },
    });
    expect(wrapper.find(".content").exists()).toBe(false);
    expect(wrapper.find("[role=status]").exists()).toBe(true);
  });

  it("offers no retry for a forbidden error", () => {
    const wrapper = mount(PageState, {
      props: { error: new GatewayError("no", "forbidden", 403) },
    });
    expect(wrapper.find("button").exists()).toBe(false);
  });

  it("offers a retry for a server error", () => {
    const wrapper = mount(PageState, {
      props: { error: new GatewayError("boom", "server", 500) },
    });
    expect(wrapper.find("button").exists()).toBe(true);
  });
});

describe("i18n helpers", () => {
  it("substitutes every placeholder and leaves unknown ones alone", () => {
    expect(interpolate("{a} and {b}", { a: 1, b: "two" })).toBe("1 and two");
    expect(interpolate("{missing}", {})).toBe("{missing}");
  });

  it("maps browser tags onto the supported set", () => {
    expect(normalizeLocale("zh-CN")).toBe("zh-Hans");
    expect(normalizeLocale("zh-TW")).toBe("zh-Hant");
    expect(normalizeLocale("fr-CA")).toBe("fr");
    expect(normalizeLocale("de-DE")).toBeNull();
    expect(normalizeLocale("en-US")).toBe("en");
  });

  it("declares the language and direction on the document element", async () => {
    const { setNoaLocale } = await import("./i18n");
    setNoaLocale("ar");
    expect(document.documentElement.lang).toBe("ar");
    expect(document.documentElement.dir).toBe("rtl");
    setNoaLocale("zh-Hans");
    expect(document.documentElement.lang).toBe("zh-Hans");
    expect(document.documentElement.dir).toBe("ltr");
    setNoaLocale("en");
  });

  it("renders a zh-Hans time word for an English browser", async () => {
    const { setLocale } = await import("@celestia-island/hikari");
    // hikari ships the common.time bundle; install this package's tables first.
    const { installNoaI18n } = await import("./i18n");
    installNoaI18n();
    await setLocale("zh-Hans");
    const relative = useRelativeTime();
    const twoMinsAgo = Date.now() - 2 * 60_000;
    expect(relative(twoMinsAgo)).toContain("分钟");
  });
});
