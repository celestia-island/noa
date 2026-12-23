import { flushPromises, mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { beforeEach, describe, expect, it } from "vitest";
import { defineComponent, h, nextTick } from "vue";

import { provideActionBar } from "@celestia-island/hikari";

import { setRpcClientFactory } from "@/api/gateway";
import type { MirrorJob } from "@/bindings";
import { installNoaI18n } from "@/i18n";
import { useSessionStore } from "@/stores/session";
import { FakeRpcHub, statusRefusal, type RecordedCall, type Responder } from "@/test/rpcFake";
import MirrorView from "./MirrorView";

// The mirror page (slice 7b) over the recording RPC fake: the shell Create
// action (write) opens one dialog that creates or edits a job and sends the
// whole typed record through `mirror.jobs.upsert` (branches split on commas
// and trimmed, the name locked on an edit); a row Run now sends `mirror.run
// { job }` and shows the started notice; Delete is admin-only, sits behind a
// confirm naming the job and reports when the repo catalog row was kept for
// open PRs; a refused upsert keeps the dialog with the server message; and a
// reader sees the table with no Create action and no row controls.

const PILOT: MirrorJob = {
  name: "pilot",
  remote_url: "https://github.com/celestia-island/noa.git",
  github_slug: "celestia-island/noa",
  branches: ["master", "feature/x"],
  tags: false,
  pr_heads: false,
  backflow: false,
  canary_push: false,
  enabled: true,
  last_run_us: 1_700_000_000_000_000,
  last_status: "ok",
  last_detail: "imported master",
  last_lane: "git",
};

interface Shelf {
  jobs: MirrorJob[];
  repoKept?: boolean;
}

function responder(shelf: Shelf): Responder {
  return (call: RecordedCall) => {
    switch (call.method) {
      case "mirror.jobs.list":
        return shelf.jobs;
      case "mirror.jobs.upsert": {
        const job = (call.params as { job: MirrorJob }).job;
        if (!/^[a-z0-9][a-z0-9-]{0,63}$/.test(job.name)) {
          throw statusRefusal(400, "mirror job name must match ^[a-z0-9][a-z0-9-]{0,63}$")(call.method);
        }
        const existing = shelf.jobs.find((row) => row.name === job.name);
        const saved: MirrorJob = existing ? { ...existing, ...job } : job;
        shelf.jobs = existing
          ? shelf.jobs.map((row) => (row.name === job.name ? saved : row))
          : [...shelf.jobs, saved];
        return saved;
      }
      case "mirror.jobs.delete": {
        const name = (call.params as { name: string }).name;
        if (!shelf.jobs.some((row) => row.name === name)) {
          throw statusRefusal(404, `mirror job '${name}' not found`)(call.method);
        }
        shelf.jobs = shelf.jobs.filter((row) => row.name !== name);
        return { deleted: true, repo_kept: shelf.repoKept ?? false };
      }
      case "mirror.run":
        return { started: true };
      default:
        return null;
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
          {h(MirrorView)}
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

/** One text field of the job form, found by its rendered label. */
function fieldInput(root: ReturnType<typeof mount>, label: string) {
  const field = root
    .findAll(".hk-input-wrapper")
    .find((candidate) => candidate.find(".hk-input-label").text().startsWith(label));
  expect(field, `field "${label}"`).toBeDefined();
  return field!.find("input.hk-input-element");
}

/** One checkbox of the job form, found by its rendered label. */
function checkbox(root: ReturnType<typeof mount>, label: string) {
  const box = root
    .findAll(".hk-checkbox")
    .find((candidate) => candidate.text().trim() === label);
  expect(box, `checkbox "${label}"`).toBeDefined();
  return box!.find("input.hk-checkbox-input");
}

describe("mirror page", () => {
  let hub: FakeRpcHub;

  beforeEach(() => {
    installNoaI18n();
    window.localStorage.setItem("noa.server_base_url", "http://noa.test");
    window.localStorage.setItem("noa.server_token", "test-token");
    hub = new FakeRpcHub();
    setRpcClientFactory(hub.factory);
    document.body.innerHTML = "";
  });

  it("lists the jobs and gates every write control by role", async () => {
    const shelf: Shelf = { jobs: [PILOT] };
    hub.respond = responder(shelf);
    const reader = await mountPage("reader");
    try {
      expect(hub.calls("mirror.jobs.list").map((call) => call.params)).toEqual([{}]);
      expect(reader.wrapper.text()).toContain("pilot");
      expect(reader.wrapper.text()).toContain("https://github.com/celestia-island/noa.git");
      expect(reader.wrapper.text()).toContain("master, feature/x");
      expect(actionButton(reader.wrapper, "New job")).toBeUndefined();
      expect(rowButtons(reader.wrapper, "pilot", "Edit")).toHaveLength(0);
      expect(rowButtons(reader.wrapper, "pilot", "Run now")).toHaveLength(0);
      expect(rowButtons(reader.wrapper, "pilot", "Delete")).toHaveLength(0);
      expect(reader.wrapper.findAll(".noa-mirror-actions button")).toHaveLength(0);
    } finally {
      reader.wrapper.unmount();
    }

    // A reader empty list names the operator affordance, no Create action.
    hub.respond = responder({ jobs: [] });
    const emptyReader = await mountPage("reader");
    try {
      expect(emptyReader.wrapper.text()).toContain("No mirror jobs exist yet");
      expect(emptyReader.wrapper.text()).not.toContain("New job");
    } finally {
      emptyReader.wrapper.unmount();
    }

    hub.respond = responder(shelf);
    const operator = await mountPage("operator");
    try {
      expect(actionButton(operator.wrapper, "New job")).toBeDefined();
      expect(rowButtons(operator.wrapper, "pilot", "Edit")).toHaveLength(1);
      expect(rowButtons(operator.wrapper, "pilot", "Run now")).toHaveLength(1);
      // Delete is admin-only: an operator sees neither button nor column.
      expect(rowButtons(operator.wrapper, "pilot", "Delete")).toHaveLength(0);
      expect(operator.wrapper.text()).not.toContain("Delete");
    } finally {
      operator.wrapper.unmount();
    }

    const admin = await mountPage("admin");
    try {
      expect(rowButtons(admin.wrapper, "pilot", "Delete")).toHaveLength(1);
    } finally {
      admin.wrapper.unmount();
    }
  });

  it("creates a job from the header action with the typed job and reloads", async () => {
    const shelf: Shelf = { jobs: [] };
    hub.respond = responder(shelf);
    const { wrapper } = await mountPage("operator");
    try {
      // The writer empty copy points at the Create affordance.
      expect(wrapper.text()).toContain("Select New job");
      await actionButton(wrapper, "New job")!.trigger("click");
      await settle(2);
      expect(modal(wrapper).text()).toContain("Create a mirror job");
      await fieldInput(wrapper, "Job name").setValue("nightly");
      await fieldInput(wrapper, "Upstream URL").setValue("  https://github.com/celestia-island/other.git  ");
      await fieldInput(wrapper, "GitHub slug").setValue("celestia-island/other");
      await fieldInput(wrapper, "Branches").setValue(" master , feature/x ,, ");
      await checkbox(wrapper, "Mirror tags").setValue(true);
      await checkbox(wrapper, "Mirror pull request heads").setValue(true);
      await checkbox(wrapper, "Push mirrored state back to the origin").setValue(true);
      await checkbox(wrapper, "Canary push the first branch").setValue(true);
      // Enabled defaults to true for a new job.
      expect((checkbox(wrapper, "Enabled").element as HTMLInputElement).checked).toBe(true);
      expect(hub.count("mirror.jobs.upsert")).toBe(0);
      await modalButton(wrapper, "Create job")!.trigger("click");
      await settle(4);
      expect(hub.calls("mirror.jobs.upsert").map((call) => call.params)).toEqual([
        {
          job: {
            name: "nightly",
            remote_url: "https://github.com/celestia-island/other.git",
            github_slug: "celestia-island/other",
            branches: ["master", "feature/x"],
            tags: true,
            pr_heads: true,
            backflow: true,
            canary_push: true,
            enabled: true,
          },
        },
      ]);
      // The list reloaded with the new row and the dialog closed.
      expect(hub.count("mirror.jobs.list")).toBe(2);
      expect(wrapper.findAll(".hk-table-row").map((row) => row.text()).join(" ")).toContain("nightly");
      await settleLeave(wrapper);
      expect(wrapper.find(".noa-mirror-form").exists()).toBe(false);
    } finally {
      wrapper.unmount();
    }
  });

  it("edits a job with the dialog prefilled and the name locked", async () => {
    const shelf: Shelf = { jobs: [PILOT] };
    hub.respond = responder(shelf);
    const { wrapper } = await mountPage("operator");
    try {
      await rowButtons(wrapper, "pilot", "Edit")[0]!.trigger("click");
      await settle(2);
      expect(modal(wrapper).text()).toContain("Edit mirror job");
      const name = fieldInput(wrapper, "Job name");
      expect((name.element as HTMLInputElement).value).toBe("pilot");
      expect((name.element as HTMLInputElement).disabled).toBe(true);
      expect((fieldInput(wrapper, "Upstream URL").element as HTMLInputElement).value).toBe(
        "https://github.com/celestia-island/noa.git",
      );
      expect((fieldInput(wrapper, "GitHub slug").element as HTMLInputElement).value).toBe(
        "celestia-island/noa",
      );
      expect((fieldInput(wrapper, "Branches").element as HTMLInputElement).value).toBe("master, feature/x");
      expect((checkbox(wrapper, "Enabled").element as HTMLInputElement).checked).toBe(true);
      expect((checkbox(wrapper, "Mirror tags").element as HTMLInputElement).checked).toBe(false);
      // Change the file list and one flag; the name stays locked.
      await fieldInput(wrapper, "Upstream URL").setValue("file:///srv/other.git");
      await fieldInput(wrapper, "Branches").setValue("main, release/v2");
      await checkbox(wrapper, "Mirror tags").setValue(true);
      expect(hub.count("mirror.jobs.upsert")).toBe(0);
      await modalButton(wrapper, "Save changes")!.trigger("click");
      await settle(4);
      expect(hub.calls("mirror.jobs.upsert").map((call) => call.params)).toEqual([
        {
          job: {
            name: "pilot",
            remote_url: "file:///srv/other.git",
            github_slug: "celestia-island/noa",
            branches: ["main", "release/v2"],
            tags: true,
            pr_heads: false,
            backflow: false,
            canary_push: false,
            enabled: true,
          },
        },
      ]);
      expect(hub.count("mirror.jobs.list")).toBe(2);
      expect(wrapper.findAll(".hk-table-row").map((row) => row.text()).join(" ")).toContain("main, release/v2");
    } finally {
      wrapper.unmount();
    }
  });

  it("runs a job now, sending mirror.run with the job name and showing the notice", async () => {
    const shelf: Shelf = { jobs: [PILOT] };
    hub.respond = responder(shelf);
    const { wrapper } = await mountPage("operator");
    try {
      await rowButtons(wrapper, "pilot", "Run now")[0]!.trigger("click");
      await settle(4);
      expect(hub.calls("mirror.run").map((call) => call.params)).toEqual([{ job: "pilot" }]);
      expect(wrapper.find(".hk-alert-info").text()).toContain(
        "Started “pilot”. The list updates on its own when the run finishes.",
      );
      // The run is asynchronous: the row is not reloaded on the ack.
      expect(hub.count("mirror.jobs.list")).toBe(1);
    } finally {
      wrapper.unmount();
    }
  });

  it("deletes only after confirm, admin-only, and reports the kept repo row", async () => {
    const shelf: Shelf = { jobs: [PILOT], repoKept: true };
    hub.respond = responder(shelf);
    const { wrapper } = await mountPage("admin");
    try {
      await rowButtons(wrapper, "pilot", "Delete")[0]!.trigger("click");
      await settle(2);
      expect(modal(wrapper).text()).toContain("Delete mirror job");
      expect(modal(wrapper).text()).toContain("Delete mirror job “pilot”?");
      expect(modal(wrapper).text()).toContain("This cannot be undone.");
      // Opening the confirm deleted nothing yet.
      expect(hub.count("mirror.jobs.delete")).toBe(0);
      await modalButton(wrapper, "Delete")!.trigger("click");
      await settle(4);
      expect(hub.calls("mirror.jobs.delete").map((call) => call.params)).toEqual([{ name: "pilot" }]);
      expect(hub.count("mirror.jobs.list")).toBe(2);
      expect(wrapper.findAll(".hk-table-row")).toHaveLength(0);
      expect(wrapper.find(".hk-alert-info").text()).toContain(
        "Deleted “pilot”. Its repository catalog row was kept because open merge requests still reference it (or the list could not be read).",
      );
      await settleLeave(wrapper);
      expect(wrapper.find(".hk-modal-content").exists()).toBe(false);
    } finally {
      wrapper.unmount();
    }
  });

  it("keeps the dialog open with the server message when the upsert is refused", async () => {
    const shelf: Shelf = { jobs: [] };
    hub.respond = responder(shelf);
    const { wrapper } = await mountPage("operator");
    try {
      await actionButton(wrapper, "New job")!.trigger("click");
      await settle(2);
      await fieldInput(wrapper, "Job name").setValue("Bad");
      await fieldInput(wrapper, "Upstream URL").setValue("https://github.com/celestia-island/noa.git");
      await fieldInput(wrapper, "GitHub slug").setValue("celestia-island/noa");
      await fieldInput(wrapper, "Branches").setValue("master");
      await modalButton(wrapper, "Create job")!.trigger("click");
      await settle(4);
      expect(hub.count("mirror.jobs.upsert")).toBe(1);
      expect(modal(wrapper).text()).toContain("Create a mirror job");
      expect(modal(wrapper).find(".hk-alert-error").text()).toContain("mirror job name must match");
      // The refusal wrote nothing and the list was not reloaded.
      expect(shelf.jobs).toEqual([]);
      expect(hub.count("mirror.jobs.list")).toBe(1);
      expect(wrapper.find(".hk-table-row").exists()).toBe(false);
      // Fixing the name lets the same dialog succeed.
      await fieldInput(wrapper, "Job name").setValue("pilot");
      await modalButton(wrapper, "Create job")!.trigger("click");
      await settle(4);
      expect(hub.count("mirror.jobs.upsert")).toBe(2);
      expect(hub.count("mirror.jobs.list")).toBe(2);
      expect(wrapper.findAll(".hk-table-row").map((row) => row.text()).join(" ")).toContain("pilot");
    } finally {
      wrapper.unmount();
    }
  });

  it("keeps a stored branch name with a comma when an edit leaves the branch text untouched", async () => {
    const COMMA: MirrorJob = { ...PILOT, name: "comma", branches: ["release,a"] };
    const shelf: Shelf = { jobs: [COMMA] };
    hub.respond = responder(shelf);
    const { wrapper } = await mountPage("operator");
    try {
      await rowButtons(wrapper, "comma", "Edit")[0]!.trigger("click");
      await settle(2);
      expect((fieldInput(wrapper, "Branches").element as HTMLInputElement).value).toBe("release,a");
      // Only the URL changes; the branch field is left alone, so the list
      // is saved verbatim instead of being split on the comma.
      await fieldInput(wrapper, "Upstream URL").setValue("file:///srv/other.git");
      await modalButton(wrapper, "Save changes")!.trigger("click");
      await settle(4);
      expect(hub.calls("mirror.jobs.upsert").map((call) => call.params)).toEqual([
        {
          job: {
            name: "comma",
            remote_url: "file:///srv/other.git",
            github_slug: "celestia-island/noa",
            branches: ["release,a"],
            tags: false,
            pr_heads: false,
            backflow: false,
            canary_push: false,
            enabled: true,
          },
        },
      ]);
    } finally {
      wrapper.unmount();
    }
  });

  it("reports a plain delete when the repository catalog row was not kept", async () => {
    const shelf: Shelf = { jobs: [PILOT], repoKept: false };
    hub.respond = responder(shelf);
    const { wrapper } = await mountPage("admin");
    try {
      await rowButtons(wrapper, "pilot", "Delete")[0]!.trigger("click");
      await settle(2);
      await modalButton(wrapper, "Delete")!.trigger("click");
      await settle(4);
      expect(hub.calls("mirror.jobs.delete").map((call) => call.params)).toEqual([{ name: "pilot" }]);
      expect(wrapper.find(".hk-alert-info").text()).toContain("Deleted “pilot”.");
      expect(wrapper.find(".hk-alert-info").text()).not.toContain("catalog row was kept");
    } finally {
      wrapper.unmount();
    }
  });
});
