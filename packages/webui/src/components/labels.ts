// Shared label visuals: the catalog palette and the WCAG contrast rule every
// label badge (merge-request overview, list column, catalog page) paints
// with.
//
// A badge paints the catalog colour as its background and DERIVES the text
// colour from that hex's luminance (WCAG weights), so contrast stays readable
// in the dark theme instead of trusting the page foreground on every fill. A
// malformed colour is never injected into CSS: it falls back to the default
// badge variant.

/** The eight colours the create form offers; one is always selected. */
export const LABEL_PALETTE = [
  "#2563eb",
  "#059669",
  "#d97706",
  "#dc2626",
  "#7c3aed",
  "#db2777",
  "#0891b2",
  "#64748b",
] as const;

const HEX_COLOR = /^#[0-9a-f]{6}$/i;

/** The badge background for a catalog colour: the hex when it is a valid
 *  `#rrggbb`, else null (the default variant paints instead). */
export function labelColor(color: string): string | null {
  return HEX_COLOR.test(color) ? color : null;
}

const INK = "#111827";

function channelLuminance(color: string): number {
  const channels = [1, 3, 5].map((at) => {
    const channel = parseInt(color.slice(at, at + 2), 16) / 255;
    return channel <= 0.03928 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * (channels[0] ?? 0) + 0.7152 * (channels[1] ?? 0) + 0.0722 * (channels[2] ?? 0);
}

function contrastRatio(a: number, b: number): number {
  const lighter = Math.max(a, b);
  const darker = Math.min(a, b);
  return (lighter + 0.05) / (darker + 0.05);
}

/** Readable text for a coloured background: pick whichever of white and the
 *  dark ink actually has the HIGHER WCAG contrast ratio against the fill
 *  (a fixed luminance threshold left mid-tone palette colours below 4.5:1). */
export function contrastText(color: string): string {
  const fill = channelLuminance(color);
  const white = contrastRatio(1, fill);
  const ink = contrastRatio(channelLuminance(INK), fill);
  return ink > white ? INK : "#ffffff";
}
