import { flushPromises, mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { defineComponent, h, nextTick } from "vue";

import { provideActionBar } from "@celestia-island/hikari";

import { setRpcClientFactory } from "@/api/gateway";
import type { PeopleCascade, UserCreateParams, UserDeleteParams, UserRecord } from "@/bindings";
import { installNoaI18n } from "@/i18n";
import { useSessionStore } from "@/stores/session";
import { FakeRpcHub, guardRefusal, statusRefusal, type RecordedCall, type Responder } from "@/test/rpcFake";
import UsersView from "./UsersView";

// The users page (slice 7a) over the recording RPC fake: the shell's Create
// action opens a name + role dialog that calls `users.create` and then
// reveals the ONE-TIME token from the answer (Copy puts it on the
// clipboard; closing drops it); a row's Rotate token reopens the same dialog
// with the name locked and the row's role, and sends the same name + role
// (a different role there is the role change); Delete opens a confirm naming
// the user and only then calls `users.delete`, reloading the list and
// reporting the cascade counts; a refused create keeps the dialog open with
// the server's own message; and a reader or operator never gets past the
// 403: the lane pauses, no account write is ever sent, no control is shown.

const DANA: UserRecord = { name: "dana", role: "operator", created_us: 1_700_000_000_000_000 };
const EVE: UserRecord = { name: "eve", role: "reader", created_us: 1_700_000_100_000_000 };

interface Shelf {
  users: UserRecord[];
  cleared?: PeopleCascade;
}

/** Fixture tokens: 64 hex characters each, distinct per mint, never a real
 *  credential. The pins are the SHAPE and which reveal shows which, not
 *  their value. */
let minted = 0;
const nextToken = () => (++minted).toString(16).padStart(64, "0");

function responder(shelf: Shelf): Responder {
  return (call: RecordedCall) => {
    switch (call.method) {
      case "users.list":
        return { users: shelf.users };
      case "users.create": {
        const params = call.params as UserCreateParams;
        if (params.name === "Dana") {
          throw statusRefusal(400, "user name must match ^[a-z0-9][a-z0-9-]{0,63}$")(call.method);
        }
        if (params.name === "bootstrap") {
          throw statusRefusal(400, "'bootstrap' is the bootstrap identity, not a user row")(call.method);
        }
        const existing = shelf.users.find((user) => user.name === params.name);
        const user: UserRecord = existing
          ? { ...existing, role: params.role }
          : { name: params.name, role: params.role, created_us: 1_700_000_200_000_000 };
        shelf.users = existing
          ? shelf.users.map((row) => (row.name === params.name ? user : row))
          : [...shelf.users, user];
        return { user, token: nextToken(), created: !existing, note: "store this token now" };
      }
      case "users.delete": {
        const params = call.params as UserDeleteParams;
        if (!shelf.users.some((user) => user.name === params.name)) {
          throw statusRefusal(404, `user '${params.name}' not found`)(call.method);
        }
        shelf.users = shelf.users.filter((user) => user.name !== params.name);
        return {
          deleted: true,
          cleared: shelf.cleared ?? { assignee: 0, reviewers: 0, verdicts: 0, comments: 0, threads: 0 },
        };
      }
      default:
        return [];
    }
  };
}

async function settle(times = 4): Promise<void> {
  for (let index = 0; index < times; index += 1) {
    await flushPromises();
    await nextTick();
  }
}

async function mountPage(role: "admin" | "operator" | "reader") {
  const pinia = createPinia();
  setActivePinia(pinia);
  useSessionStore().identity = { name: role === "admin" ? "ada" : "viewer", role };
  const Host = defineComponent({
    setup() {
      const bar = provideActionBar();
      return () => (
        <div>
          <div class="test-actions">{bar.actions.value.flatMap((render) => render())}</div>
          {h(UsersView)}
        </div>
      );
    },
  });
  // The dialogs teleport to the overlay root on <body>; stubbing Teleport
  // keeps their content in the tree so the suite can read and click it.
  const wrapper = mount(Host, {
    global: { plugins: [pinia], stubs: { teleport: true } },
  });
  await settle(4);
  return { wrapper };
}

function actionButton(root: ReturnType<typeof mount>, label: string) {
  return root.findAll(".test-actions button").find((candidate) => candidate.text() === label);
}

function rowButtons(root: ReturnType<typeof mount>, name: string, label: string) {
  const row = root.findAll(".hk-table-row").find((candidate) => candidate.text().includes(name));
  return row ? row.findAll("button").filter((candidate) => candidate.text() === label) : [];
}

function modalButton(root: ReturnType<typeof mount>, label: string) {
  return root.findAll(".hk-modal-footer button").find((candidate) => candidate.text() === label);
}

/** The dialog whose content spells `needle` (HkModal under HkAdaptiveDialog
 *  on this viewport). A closing dialog lingers in the tree through its leave
 *  transition, so the LAST match is the live one. */
function modal(root: ReturnType<typeof mount>, needle?: string) {
  const contents = root.findAll(".hk-modal-content");
  const matching = needle === undefined ? contents : contents.filter((candidate) => candidate.text().includes(needle));
  return matching[matching.length - 1]!;
}

/** Let a closing dialog finish its leave: happy-dom never fires
 *  transitionend, so the surface machine runs on its own clock (~340 ms);
 *  poll until no modal content is mid-leave. */
async function settleLeave(root: ReturnType<typeof mount>): Promise<void> {
  const deadline = Date.now() + 2000;
  while (root.find(".hk-modal-content-leave-active").exists() && Date.now() < deadline) {
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  await settle(2);
}

/** Drive the role select the way its popup would: open, pick by label. */
async function pickRole(root: ReturnType<typeof mount>, label: string): Promise<void> {
  const field = root
    .findAll(".hk-select-wrapper")
    .find((candidate) => candidate.find(".hk-select-label").text() === "Role");
  expect(field, "the role select").toBeDefined();
  await field!.find(".hk-select-trigger")!.trigger("click");
  await settle(2);
  const option = [...field!.element.querySelectorAll<HTMLElement>(".hk-select-option")].find(
    (element) => element.textContent?.trim() === label,
  );
  expect(option, `role option "${label}"`).toBeTruthy();
  option!.dispatchEvent(new MouseEvent("click", { bubbles: true }));
  await settle(2);
}

describe("users page", () => {
  let hub: FakeRpcHub;
  let writeText: ReturnType<typeof vi.fn>;

  beforeEach(() => {
    installNoaI18n();
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.localStorage.setItem("noa.server_token", "test-token");
    hub = new FakeRpcHub();
    setRpcClientFactory(hub.factory);
    document.body.innerHTML = "";
    minted = 0;
    writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
  });

  it("lists the accounts and keeps the controls to an admin", async () => {
    hub.respond = responder({ users: [DANA, EVE] });
    const admin = await mountPage("admin");
    try {
      expect(hub.calls("users.list").map((call) => call.params)).toEqual([{}]);
      expect(admin.wrapper.text()).toContain("dana");
      expect(admin.wrapper.text()).toContain("Operator");
      expect(admin.wrapper.text()).toContain("Reader");
      expect(actionButton(admin.wrapper, "New user")).toBeDefined();
      expect(rowButtons(admin.wrapper, "dana", "Rotate token")).toHaveLength(1);
      expect(rowButtons(admin.wrapper, "eve", "Delete")).toHaveLength(1);
    } finally {
      admin.wrapper.unmount();
    }
    // An operator reaches the page by URL only to hear the guard: no list
    // row, no create action, no row control -- and no re-poll either.
    hub.respond = (call) => {
      if (call.method === "users.list") throw guardRefusal(call.method);
      return [];
    };
    const operator = await mountPage("operator");
    try {
      expect(operator.wrapper.text()).toContain("Not allowed");
      expect(actionButton(operator.wrapper, "New user")).toBeUndefined();
      expect(operator.wrapper.find(".hk-table-row").exists()).toBe(false);
    } finally {
      operator.wrapper.unmount();
    }
  });

  it("creates an account from the header action and reveals the one-time token", async () => {
    const shelf: Shelf = { users: [EVE] };
    hub.respond = responder(shelf);
    const { wrapper } = await mountPage("admin");
    try {
      const create = actionButton(wrapper, "New user");
      expect(create, "the create action is registered").toBeDefined();
      await create!.trigger("click");
      await settle(2);
      expect(modal(wrapper).text()).toContain("Create a user");
      // The role select defaults to the LEAST privileged role.
      expect(wrapper.find(".hk-select-value").text()).toBe("Reader");
      await wrapper.find(".noa-user-form input").setValue("dana");
      await pickRole(wrapper, "Operator");
      // Nothing was sent before the submit.
      expect(hub.count("users.create")).toBe(0);
      await modalButton(wrapper, "Create user")!.trigger("click");
      await settle(4);
      expect(hub.calls("users.create").map((call) => call.params)).toEqual([{ name: "dana", role: "operator" }]);
      // The list reloaded with the new row...
      expect(hub.count("users.list")).toBe(2);
      expect(wrapper.findAll(".hk-table-row").map((row) => row.text()).join(" ")).toContain("dana");
      // ...and the reveal shows the token from the answer, once, with the warning.
      const reveal = modal(wrapper, "Token for dana");
      expect(reveal.text()).toContain("Token for dana");
      expect(reveal.find(".noa-user-token").text()).toBe("0".repeat(63) + "1");
      expect(reveal.text()).toContain("shown only this once");
      // Copy puts the token on the clipboard and says so for a moment.
      await modalButton(wrapper, "Copy")!.trigger("click");
      await settle(2);
      expect(writeText).toHaveBeenCalledWith("0".repeat(63) + "1");
      expect(modalButton(wrapper, "Copied")).toBeDefined();
      // Closing drops the token: it is nowhere on the page afterwards.
      await modalButton(wrapper, "Close")!.trigger("click");
      await settleLeave(wrapper);
      expect(wrapper.find(".noa-user-token").exists()).toBe(false);
      expect(wrapper.text()).not.toContain("0".repeat(63) + "1");
    } finally {
      wrapper.unmount();
    }
  });

  it("rotates a row's token through the same dialog, sending the same name and role", async () => {
    const shelf: Shelf = { users: [DANA] };
    hub.respond = responder(shelf);
    const { wrapper } = await mountPage("admin");
    try {
      await rowButtons(wrapper, "dana", "Rotate token")[0]!.trigger("click");
      await settle(2);
      expect(modal(wrapper).text()).toContain("Rotate token");
      expect(modal(wrapper).text()).toContain("The old one stops working immediately");
      // The name is locked to the row and the role starts as the row's.
      const name = wrapper.find(".noa-user-form input").element as HTMLInputElement;
      expect(name.value).toBe("dana");
      expect(name.disabled).toBe(true);
      expect(wrapper.find(".hk-select-value").text()).toBe("Operator");
      expect(hub.count("users.create")).toBe(0);
      await modalButton(wrapper, "Rotate token")!.trigger("click");
      await settle(4);
      // A rotation IS a create of the same name: same name, the row's role.
      expect(hub.calls("users.create").map((call) => call.params)).toEqual([{ name: "dana", role: "operator" }]);
      expect(hub.count("users.list")).toBe(2);
      expect(modal(wrapper, "Token for dana").text()).toContain("Token for dana");
      expect(modal(wrapper, "Token for dana").find(".noa-user-token").text()).toBe("0".repeat(63) + "1");
      expect(modal(wrapper, "Token for dana").text()).toContain("The token was rotated");
      await modalButton(wrapper, "Close")!.trigger("click");
      await settleLeave(wrapper);
      expect(wrapper.find(".noa-user-token").exists()).toBe(false);

      // A role change is the same dialog with a different role.
      await rowButtons(wrapper, "dana", "Rotate token")[0]!.trigger("click");
      await settle(2);
      await pickRole(wrapper, "Administrator");
      await modalButton(wrapper, "Rotate token")!.trigger("click");
      await settle(4);
      expect(hub.calls("users.create").map((call) => call.params)).toEqual([
        { name: "dana", role: "operator" },
        { name: "dana", role: "admin" },
      ]);
      expect(modal(wrapper, "Token for dana").find(".noa-user-token").text()).toBe("0".repeat(63) + "2");
    } finally {
      wrapper.unmount();
    }
  });

  it("keeps the dialog open with the server's message when the create is refused", async () => {
    const shelf: Shelf = { users: [] };
    hub.respond = responder(shelf);
    const { wrapper } = await mountPage("admin");
    try {
      await actionButton(wrapper, "New user")!.trigger("click");
      await settle(2);
      await wrapper.find(".noa-user-form input").setValue("Dana");
      await modalButton(wrapper, "Create user")!.trigger("click");
      await settle(4);
      expect(hub.count("users.create")).toBe(1);
      expect(modal(wrapper).text()).toContain("Create a user");
      expect(modal(wrapper).find(".hk-alert-error").text()).toContain("user name must match");
      // Nothing was minted, so nothing is revealed.
      expect(wrapper.find(".noa-user-token").exists()).toBe(false);
      expect(hub.count("users.list")).toBe(1);
      // The reserved bootstrap name is refused the same way, inline.
      await wrapper.find(".noa-user-form input").setValue("bootstrap");
      await modalButton(wrapper, "Create user")!.trigger("click");
      await settle(4);
      expect(modal(wrapper).find(".hk-alert-error").text()).toContain("bootstrap");
      expect(shelf.users).toEqual([]);
    } finally {
      wrapper.unmount();
    }
  });

  it("deletes only on confirm, names the user, reloads the list and reports the cascade", async () => {
    const shelf: Shelf = {
      users: [DANA, EVE],
      cleared: { assignee: 1, reviewers: 2, verdicts: 3, comments: 4, threads: 0 },
    };
    hub.respond = responder(shelf);
    const { wrapper } = await mountPage("admin");
    try {
      await rowButtons(wrapper, "dana", "Delete")[0]!.trigger("click");
      await settle(2);
      expect(modal(wrapper).text()).toContain("Delete user");
      expect(modal(wrapper).text()).toContain("dana");
      expect(modal(wrapper).text()).toContain("cleared from every merge request");
      // Opening the confirm deleted nothing yet.
      expect(hub.count("users.delete")).toBe(0);
      await modalButton(wrapper, "Delete")!.trigger("click");
      await settle(4);
      expect(hub.calls("users.delete").map((call) => call.params)).toEqual([{ name: "dana" }]);
      expect(hub.count("users.list")).toBe(2);
      const rows = wrapper.findAll(".hk-table-row").map((row) => row.text());
      expect(rows).toHaveLength(1);
      expect(rows[0]).toContain("eve");
      // The counts come from the answer, never a guess.
      expect(wrapper.text()).toContain("Cleared them from 1 assignee and 2 reviewer entries");
      expect(wrapper.text()).toContain("removed 3 verdicts and 4 comments");
    } finally {
      wrapper.unmount();
    }
  });

  it("never gets past a 403 for a reader: paused lane, no write, no control", async () => {
    hub.respond = (call) => {
      if (call.method === "users.list") throw guardRefusal(call.method);
      return [];
    };
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      const { wrapper } = await mountPage("reader");
      try {
        expect(wrapper.text()).toContain("Not allowed");
        expect(wrapper.text()).toContain("Your role does not grant access to this view.");
        expect(actionButton(wrapper, "New user")).toBeUndefined();
        expect(wrapper.find("button").exists()).toBe(false);
        expect(hub.count("users.list")).toBe(1);
        await vi.advanceTimersByTimeAsync(30_000);
        await flushPromises();
        expect(hub.count("users.list")).toBe(1);
        expect(hub.count("users.create")).toBe(0);
        expect(hub.count("users.delete")).toBe(0);
      } finally {
        wrapper.unmount();
      }
    } finally {
      vi.useRealTimers();
    }
  });

  it("warns before rotating or deleting the signed-in admin's own account and never stores the token", async () => {
    const ADA: UserRecord = { name: "ada", role: "admin", created_us: 1 };
    const shelf: Shelf = { users: [ADA, DANA] };
    hub.respond = responder(shelf);
    const { wrapper } = await mountPage("admin");
    try {
      await rowButtons(wrapper, "ada", "Rotate token")[0]!.trigger("click");
      await settle(2);
      expect(modal(wrapper).text()).toContain("This is YOUR own account");
      expect(modal(wrapper).text()).toContain("signs this console out");
      await modalButton(wrapper, "Rotate token")!.trigger("click");
      await settle(4);
      // The reveal stands, and the list reload is HELD until it closes: a
      // reload right after a self-rotation would sign this console out.
      expect(modal(wrapper, "Token for ada").exists()).toBe(true);
      expect(hub.count("users.list")).toBe(1);
      // The token never reaches storage: the one place it exists is the open
      // reveal (and the answer that minted it).
      const token = modal(wrapper, "Token for ada").find(".noa-user-token").text();
      expect(token.length).toBe(64);
      const stored = Object.values({ ...window.localStorage });
      expect(stored).not.toContain(token);
      expect(JSON.stringify({ ...window.localStorage })).not.toContain(token);
      await modalButton(wrapper, "Close")!.trigger("click");
      await settleLeave(wrapper);
      expect(hub.count("users.list")).toBe(2);

      await rowButtons(wrapper, "ada", "Delete")[0]!.trigger("click");
      await settle(2);
      expect(modal(wrapper).text()).toContain("This is YOUR own account");
      expect(modal(wrapper).text()).toContain("deleting it signs this console out immediately");
    } finally {
      wrapper.unmount();
    }
  });
});
