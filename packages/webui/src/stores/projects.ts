// Project catalogue + the console's current project context.
//
// The header-centre picker and every project-scoped route read this one
// store; the selection survives reloads (`noa.project`) so a deep link and a
// fresh tab open on the same project.

import { defineStore } from "pinia";

import { gateway } from "@/api/gateway";
import type { ProjectRecord } from "@/api/types";

const SELECTED_KEY = "noa.project";

interface ProjectsState {
  items: ProjectRecord[];
  selected: string;
  loading: boolean;
  loaded: boolean;
  error: string | null;
}

export const useProjectsStore = defineStore("projects", {
  state: (): ProjectsState => ({
    items: [],
    selected: readSelected(),
    loading: false,
    loaded: false,
    error: null,
  }),
  getters: {
    names: (state) => state.items.map((item) => item.name),
    current: (state) => state.items.find((item) => item.name === state.selected) ?? null,
  },
  actions: {
    async load(force = false): Promise<void> {
      if (this.loading) return;
      if (this.loaded && !force) return;
      this.loading = true;
      this.error = null;
      try {
        this.items = await gateway.listProjects();
        this.loaded = true;
        if (this.selected && !this.items.some((item) => item.name === this.selected)) {
          this.selected = "";
          writeSelected("");
        }
      } catch (error) {
        this.error = error instanceof Error ? error.message : String(error);
      } finally {
        this.loading = false;
      }
    },
    select(name: string): void {
      this.selected = name;
      writeSelected(name);
    },
  },
});

function readSelected(): string {
  try {
    return window.localStorage.getItem(SELECTED_KEY) ?? "";
  } catch {
    return "";
  }
}

function writeSelected(name: string): void {
  try {
    if (name) window.localStorage.setItem(SELECTED_KEY, name);
    else window.localStorage.removeItem(SELECTED_KEY);
  } catch {
    /* storage disabled: selection lives for the visit */
  }
}
