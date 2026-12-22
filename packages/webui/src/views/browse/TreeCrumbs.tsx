// The breadcrumb above a tree listing, shared by both tree browsers. The
// path is buttons (every ancestor is a jump, including the root); the tail
// is the current directory, so it is plain text rather than a dead button.

import { Fragment, defineComponent, type PropType } from "vue";

import type { TreeCrumb } from "./treeBrowser";

import "./browse.scss";

export const TreeCrumbs = defineComponent({
  name: "TreeCrumbs",
  props: {
    crumbs: { type: Array as PropType<TreeCrumb[]>, required: true },
  },
  emits: {
    navigate: (_path: string) => true,
  },
  setup(props, { emit }) {
    return () => (
      <div class="noa-tree-crumbs">
        {props.crumbs.map((crumb, index) => (
          <Fragment key={crumb.path}>
            {index > 0 ? <span class="noa-tree-crumb-sep">/</span> : null}
            {crumb.current ? (
              <span>{crumb.label}</span>
            ) : (
              <button
                type="button"
                class="noa-link noa-file-link"
                onClick={() => emit("navigate", crumb.path)}
              >
                {crumb.label}
              </button>
            )}
          </Fragment>
        ))}
      </div>
    );
  },
});
