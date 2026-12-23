import { flushPromises, mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { beforeEach, describe, expect, it } from "vitest";
import { nextTick } from "vue";

import { setRpcClientFactory } from "@/api/gateway";
import type { AdminExportResult } from "@/bindings";
import { installNoaI18n } from "@/i18n";
import { useSessionStore } from "@/stores/session";
import { FakeRpcHub, statusRefusal, type RecordedCall } from "@/test/rpcFake";
import SettingsView from "./SettingsView";

// The settings page backup card (slice 7g) over the recording RPC fake:
// only an admin gets the Backup card (the same role the admin.export
// capability enforces); Export sends admin.export with {} when the output
// directory is blank (the server's noa-backup default) and { out } when
// filled; the typed manifest renders (schema, version, files with bytes
// and the abbreviated sha256 plus the full value in the title); a refusal
// shows the server's own message inline and keeps the card; a reader and
// an operator see no Backup card and send no export call at all.

const REDB_SHA = "a".repeat(64);
const BUNDLE_SHA = "0123456789abcdef".repeat(4);

const EXPORTED: AdminExportResult = {
  schema: "noa.backup/1",
  version: "0.1.2",
  out: "/srv/noa-backup",
  files: [
    { name: "noa.redb", sha256: REDB_SHA, bytes: 4096 },
    { name: "pilot.bundle", sha256: BUNDLE_SHA, bytes: 1024 },
  ],
};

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
  const wrapper = mount(SettingsView, { global: { plugins: [pinia] } });
  await settle(4);
  return { wrapper };
}

/** The backup card's output-directory input (the one field whose
 *  placeholder names the server's default directory). */
function backupInput(root: ReturnType<typeof mount>) {
  return root.find('input[placeholder="noa-backup"]');
}

function exportButton(root: ReturnType<typeof mount>) {
  return root.findAll("button").find((candidate) => candidate.text() === "Export backup");
}

describe("settings page backup export", () => {
  let hub: FakeRpcHub;

  beforeEach(() => {
    installNoaI18n();
    window.localStorage.clear();
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.localStorage.setItem("noa.server_token", "test-token");
    hub = new FakeRpcHub();
    setRpcClientFactory(hub.factory);
  });

  it("renders the Backup card for an admin and sends admin.export with no out when blank", async () => {
    hub.respond = (call: RecordedCall) => {
      if (call.method === "admin.export") return EXPORTED;
      return null;
    };
    const { wrapper } = await mountPage("admin");
    try {
      expect(wrapper.text()).toContain("Backup");
      const input = backupInput(wrapper);
      expect(input.exists()).toBe(true);
      expect(input.attributes("placeholder")).toBe("noa-backup");
      expect(wrapper.text()).toContain("A directory path on the server");
      expect(exportButton(wrapper)).toBeDefined();
      expect(hub.count("admin.export")).toBe(0);

      await exportButton(wrapper)!.trigger("click");
      await settle(4);
      expect(hub.calls("admin.export").map((call) => call.params)).toEqual([{}]);
      // The manifest renders: the notice names the directory written, the
      // facts carry schema + server version, and the file table carries
      // name, bytes and the abbreviated sha with the full value in the title.
      expect(wrapper.find(".hk-alert-info").text()).toContain("Backup written to /srv/noa-backup");
      const text = wrapper.text();
      expect(text).toContain("noa.backup/1");
      expect(text).toContain("0.1.2");
      expect(text).toContain("noa.redb");
      expect(text).toContain("4096");
      expect(text).toContain("pilot.bundle");
      expect(text).toContain("1024");
      expect(text).toContain("aaaaaaaaaaaa…");
      expect(text).toContain("0123456789ab…");
      expect(wrapper.find('[title="' + REDB_SHA + '"]').exists()).toBe(true);
      expect(wrapper.find('[title="' + BUNDLE_SHA + '"]').exists()).toBe(true);
      expect(wrapper.findAll("th").map((th) => th.text())).toEqual(["File", "Bytes", "SHA-256"]);
    } finally {
      wrapper.unmount();
    }
  });

  it("sends the trimmed directory when filled and holds the button while exporting", async () => {
    let release!: () => void;
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    hub.respond = async (call: RecordedCall) => {
      if (call.method === "admin.export") {
        await held;
        return { ...EXPORTED, out: "/srv/backups" };
      }
      return null;
    };
    const { wrapper } = await mountPage("admin");
    try {
      await backupInput(wrapper).setValue("  /srv/backups  ");
      await settle(2);
      await exportButton(wrapper)!.trigger("click");
      await settle(2);
      const busy = wrapper.findAll("button").find((candidate) => candidate.text() === "Exporting…");
      expect(busy, "the busy label while the export runs").toBeDefined();
      expect(busy!.attributes("disabled")).toBeDefined();
      expect(backupInput(wrapper).attributes("disabled")).toBeDefined();
      release();
      await settle(4);
      expect(hub.calls("admin.export").map((call) => call.params)).toEqual([{ out: "/srv/backups" }]);
      expect(wrapper.find(".hk-alert-info").text()).toContain("Backup written to /srv/backups");
    } finally {
      wrapper.unmount();
    }
  });

  it("shows the server message inline on a refusal and keeps the card", async () => {
    const message = "create out dir: Not a directory (os error 20)";
    hub.respond = (call: RecordedCall) => {
      if (call.method === "admin.export") {
        throw statusRefusal(500, message)(call.method);
      }
      return null;
    };
    const { wrapper } = await mountPage("admin");
    try {
      await backupInput(wrapper).setValue("/srv/blocked/backup");
      await settle(2);
      await exportButton(wrapper)!.trigger("click");
      await settle(4);
      expect(hub.calls("admin.export").map((call) => call.params)).toEqual([{ out: "/srv/blocked/backup" }]);
      expect(wrapper.find(".hk-alert-error").text()).toContain(message);
      // The card and its form survive the refusal; nothing rendered as a
      // successful manifest.
      expect(backupInput(wrapper).exists()).toBe(true);
      expect(exportButton(wrapper)).toBeDefined();
      expect(wrapper.find(".hk-alert-info").exists()).toBe(false);
    } finally {
      wrapper.unmount();
    }
  });

  it("gives a reader and an operator no Backup card and no export call", async () => {
    hub.respond = (call: RecordedCall) => {
      if (call.method === "admin.export") {
        throw statusRefusal(403, "identity lacks 'admin' for admin.export")(call.method);
      }
      return null;
    };
    for (const role of ["reader", "operator"] as const) {
      const { wrapper } = await mountPage(role);
      try {
        expect(wrapper.text()).not.toContain("Backup");
        expect(backupInput(wrapper).exists()).toBe(false);
        expect(exportButton(wrapper)).toBeUndefined();
        expect(hub.count("admin.export")).toBe(0);
      } finally {
        wrapper.unmount();
      }
    }
  });
});
