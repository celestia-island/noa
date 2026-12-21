import { computed, defineComponent, type PropType, type VNode } from "vue";
import { useRoute, useRouter } from "vue-router";

import {
  HkAdminHeader,
  HkHeaderPicker,
  HkIconButton,
  HkLocalePicker,
  useChromeActionSize,
  type HkPickerOption,
} from "@celestia-island/hikari";

import { NOA_LANGUAGE_OPTIONS, setNoaLocale, useLocale, useT } from "@/i18n";
import { useProjectsStore } from "@/stores/projects";
import { useSessionStore } from "@/stores/session";

/**
 * The console's top bar, in the family's three-wing anatomy:
 *
 *   start  — hikari's `HkAdminHeader` title (⌘ the view you are on) with the
 *            mobile drawer button, and the identity/account menu when an
 *            account exists (none yet: the server still authenticates with a
 *            bearer token, so the identity carrier is the settings entry),
 *   centre — the PROJECT PICKER: the console's one context selector. Every
 *            project-scoped route reads the same store, so the picker and a
 *            deep link can never disagree,
 *   end    — the page's registered action cluster (create/filter/search/
 *            window slots, provided by the shell's action-bar channel) plus
 *            the global entries: language, settings.
 *
 * The page-level subject switcher is NOT here — it belongs to the footer's
 * centre slot (page-chrome grammar), see AppFooter.
 */
export const AppHeader = defineComponent({
  name: "AppHeader",
  props: {
    title: { type: String, required: true },
    compact: { type: Boolean, default: false },
    showHamburger: { type: Boolean, default: false },
    actions: { type: Array as PropType<VNode[]>, default: () => [] },
    centre: { type: Function as PropType<(() => VNode[]) | undefined>, default: undefined },
    onHamburger: { type: Function as PropType<(() => void) | undefined>, default: undefined },
    onOpenDrawer: { type: Function as PropType<(() => void) | undefined>, default: undefined },
  },
  setup(props) {
    const route = useRoute();
    const router = useRouter();
    const projects = useProjectsStore();
    const session = useSessionStore();
    const { t } = useT();
    const locale = useLocale();
    // The same size ladder every page action rides: a hard-coded 28 next to a
    // 32 sibling reads as a different button family.
    const chromeSize = useChromeActionSize();

    const currentProject = computed(() => {
      const fromRoute = route.params["project"];
      if (typeof fromRoute === "string" && fromRoute) return fromRoute;
      return projects.selected ?? "";
    });

    const pickerOptions = computed<HkPickerOption[]>(() => [
      { value: "", label: t("header.allProjects") },
      ...projects.items.map((project) => ({ value: project.name, label: project.name })),
    ]);

    function onPickProject(value: string) {
      projects.select(value);
      void router.push(value ? `/projects/${value}` : "/projects");
    }

    // The account area has no menu to open (the server authenticates with a
    // bearer token, not a login session), so the identity the connection
    // resolved to is a muted LABEL: name + role, with the full sentence in
    // `title`. A server that never answers `me` renders nothing here rather
    // than a placeholder.
    const identityLabel = computed(() => {
      const identity = session.identity;
      if (!identity) return null;
      const role = t("users.role." + identity.role);
      return {
        text: t("header.identity", { name: identity.name, role }),
        title: t("header.identityTitle", { name: identity.name, role }),
      };
    });

    return () => (
      <HkAdminHeader
        compact={props.compact}
        title={props.title}
        showHamburger={props.showHamburger}
        onHamburger={props.onHamburger}
        actions={[
          ...props.actions,
          <HkLocalePicker
            key="locale"
            locales={NOA_LANGUAGE_OPTIONS}
            currentLocale={locale.value}
            onSelect={(code: string) => setNoaLocale(code)}
          />,
          ...(identityLabel.value !== null
            ? [
                <span
                  key="identity"
                  class="noa-identity noa-muted"
                  title={identityLabel.value.title}
                >
                  {identityLabel.value.text}
                </span>,
              ]
            : []),
          <HkIconButton
            key="settings"
            icon="Settings"
            size={chromeSize.value}
            variant="ghost"
            aria-label={t("header.settings")}
            onClick={() => void router.push("/settings")}
          />,
        ]}
        v-slots={{
          center: () => (
            <div class="noa-header-center">
              <HkHeaderPicker
                modelValue={currentProject.value}
                options={pickerOptions.value}
                placeholder={t("header.projectPicker")}
                panelTitle={t("header.project")}
                onUpdate:modelValue={onPickProject}
              />
              {props.centre ? props.centre() : null}
            </div>
          ),
        }}
      />
    );
  },
});
