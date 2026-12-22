// Shared milestone helpers: the due date's wire spelling.
//
// The server stores a due date as Unix MICROSECONDS (`due_us`); the
// console's picker speaks ISO calendar days (`YYYY-MM-DD`). The two are
// bridged through NOON UTC of that day, so every timezone within ±12 hours
// reads a stored due date back as the SAME calendar day the picker chose,
// and the localized date-only rendering never shows the day after.

import { formatDate } from "@celestia-island/hikari";

/** The picker's ISO day as the server's `due_us`. */
export function dueDateToUs(iso: string): number {
  return Date.parse(iso + "T12:00:00Z") * 1000;
}

/** The server's `due_us` as the picker's ISO day; null when there is none. */
export function dueUsToDate(us: number | null | undefined): string | null {
  if (us === null || us === undefined) return null;
  const millis = us / 1000;
  // A value outside Date's range (a row written before the server bounded
  // `due_us`) would make `toISOString` throw and take the whole page down;
  // such a row reads as "no due date" instead.
  if (!Number.isFinite(millis) || Math.abs(millis) > 8.64e15) return null;
  return new Date(millis).toISOString().slice(0, 10);
}

/** The due day as a localized date-only string; "" when there is none. */
export function dueLabel(us: number | null | undefined): string {
  const iso = dueUsToDate(us);
  return iso === null ? "" : formatDate(dueDateToUs(iso) / 1000);
}
