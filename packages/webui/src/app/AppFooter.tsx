import { computed, defineComponent, type PropType, type VNode } from "vue";

import {
  HkCornerText,
  HkStatusBar,
  useBreakpoint,
  useDataFreshness,
  type HkCornerTextEntry,
} from "@celestia-island/hikari";

import { NOA_DOCS_URL } from "@/constants";
import { useT } from "@/i18n";
import { useSessionStore } from "@/stores/session";

/**
 * The status band's three zones (the band itself is the shell's: HkFaceShell
 * renders `.s-status-bar` and this fills it):
 *
 *   left   — the live connection pill: hikari's StatusBar in its non-band
 *            form, carrying the console version, the transport tier,
 *            latency, the server address and the page-data freshness light
 *            (yellow = a polling lane is behind, click = re-run the lanes).
 *            One pill for the whole app; no page wires its own,
 *   centre — the page-level SUBJECT SWITCHER channel: a mounted view
 *            registers its own switcher through `useActionBar()
 *            .setFooterCenter` (a merge-request state filter, a run-kind
 *            filter, …). Absent => the zone stays empty rather than showing
 *            a dead control (page-chrome grammar: the switcher never goes
 *            in a strip above the content it re-renders),
 *   right  — the corner lane: the console build stamp and the docs link.
 *
 * Nothing here writes its own fixed band, own colour literals or own
 * connection wiring — those are hikari's (one pill, one light, one band).
 */
export const AppFooter = defineComponent({
  name: "AppFooter",
  props: {
    centre: { type: Function as PropType<(() => VNode[]) | undefined>, default: undefined },
  },
  setup(props) {
    const { t } = useT();
    const session = useSessionStore();
    const breakpoint = useBreakpoint();
    const freshness = useDataFreshness();

    const cornerItems = computed<HkCornerTextEntry[]>(() => {
      const items: HkCornerTextEntry[] = [
        { key: "console", text: `noa ${__APP_VERSION__}` },
      ];
      if (!breakpoint.isMobile.value) {
        items.push({ key: "docs", text: t("footer.docs"), href: NOA_DOCS_URL });
      }
      return items;
    });

    return () => (
      <>
        <div class="s-status-bar-left">
          <HkStatusBar
            standalone={false}
            compact={breakpoint.isMobile.value}
            inlineVersions={breakpoint.isMobile.value}
            version={__APP_VERSION__}
            connectionStatus={session.state}
            latencyMs={session.latencyMs ?? undefined}
            transportTier={session.transportTier}
            extraDetails={[
              {
                key: "server",
                label: t("footer.engine"),
                value: session.serverUrl,
              },
            ]}
            dataStatus={freshness.state.value}
            dataLanes={freshness.lanes.value.map((lane) => ({
              key: lane.key,
              label: lane.label,
              lastOkAt: lane.lastOkAt,
            }))}
            onRefreshData={freshness.refreshStale}
          />
        </div>

        <div class="s-status-bar-center noa-status-bar-center">
          {props.centre ? props.centre() : null}
        </div>

        <div class="s-status-bar-right noa-status-bar-right">
          <HkCornerText align="end" items={cornerItems.value} />
        </div>
      </>
    );
  },
});
