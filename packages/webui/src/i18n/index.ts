// The console's i18n entry point.
//
// The family's UI strings live in hikari's own flat locale context — the
// same table shape the Rust `hikari-i18n` crate consumes — so this module
// registers noa's table into it (`mergeMessages`) and then reads through
// hikari's `useI18n`. There is exactly ONE message store for the shell and
// every widget it renders; a second i18n instance (vue-i18n) would split
// the surface in two and make a tairitsu port translate the same strings
// twice.
//
// Language set and order match the repository's documentation set
// (noa/docs/lagrange.toml): en, zh-Hans, zh-Hant, ja, ko, fr, es, ru, ar.
// hikari ships two more (de, pt); the console deliberately does not offer
// a language it has no table for.

import { computed } from "vue";

import {
  HK_LOCALE_CATALOG,
  activeLocale,
  formatRelativeTime,
  mergeMessages,
  setLocale,
  useI18n,
} from "@celestia-island/hikari";

import { NOA_MESSAGES } from "./messages";

export const NOA_LANGUAGES = ["en", "zh-Hans", "zh-Hant", "ja", "ko", "fr", "es", "ru", "ar"] as const;

export type NoaLanguage = (typeof NOA_LANGUAGES)[number];

const STORAGE_KEY = "noa.locale";

export interface NoaLanguageOption {
  code: string;
  label: string;
}

/** The picker's rows: our language set, with hikari's endonyms (one
 *  catalog, two consumers — the same list the widgets use). Unknown codes
 *  fall back to the code itself rather than disappearing. */
export const NOA_LANGUAGE_OPTIONS: NoaLanguageOption[] = NOA_LANGUAGES.map((code) => ({
  code,
  label: HK_LOCALE_CATALOG.find((entry) => entry.code === code)?.label ?? code,
}));

let installed = false;

/** Register every message table with hikari once, then adopt the language
 *  the browser (or a previous visit) asked for. Idempotent: the module
 *  records whether it already ran, so a second call only re-applies the
 *  current preference. */
export function installNoaI18n(): void {
  if (!installed) {
    for (const [locale, table] of Object.entries(NOA_MESSAGES)) {
      mergeMessages(table, locale);
    }
    installed = true;
  }
  applyDocumentLocale(resolveInitialLocale());
}

/** `?lang=` wins (a linkable, deep-linkable language), then the stored
 *  preference, then the browser's first supported language, then English. */
export function resolveInitialLocale(): NoaLanguage {
  const fromQuery = new URLSearchParams(window.location.search).get("lang");
  const fromHash = new URLSearchParams(window.location.hash.split("?")[1] ?? "").get("lang");
  const stored = safeStorageGet(STORAGE_KEY);
  const candidates = [fromQuery, fromHash, stored];
  for (const candidate of candidates) {
    const normalized = normalizeLocale(candidate);
    if (normalized) return normalized;
  }
  for (const browserLocale of navigator.languages ?? [navigator.language]) {
    const normalized = normalizeLocale(browserLocale);
    if (normalized) return normalized;
  }
  return "en";
}

/** Map an arbitrary BCP-47 tag onto the supported set: exact match first,
 *  then script-qualified Chinese, then the base language. */
export function normalizeLocale(raw: string | null | undefined): NoaLanguage | null {
  if (!raw) return null;
  const tag = raw.trim().toLowerCase();
  if (!tag) return null;
  const exact = NOA_LANGUAGES.find((code) => code.toLowerCase() === tag);
  if (exact) return exact;
  if (tag.startsWith("zh")) {
    if (tag.includes("hant") || tag.includes("tw") || tag.includes("hk") || tag.includes("mo")) {
      return "zh-Hant";
    }
    return "zh-Hans";
  }
  const base = tag.split("-")[0] ?? "";
  return NOA_LANGUAGES.find((code) => code.split("-")[0] === base) ?? null;
}

/** Switch the console language and remember it. The URL keeps carrying
 *  `?lang=` while a link asked for one, so a shared link stays readable. */
export function setNoaLocale(locale: string): void {
  const normalized = normalizeLocale(locale);
  if (!normalized) return;
  safeStorageSet(STORAGE_KEY, normalized);
  applyDocumentLocale(normalized);
}

export interface NoaTranslate {
  (key: string, params?: Record<string, string | number>): string;
}

/** The one translation function pages use.
 *
 *  Keys are written WITHOUT the `noa::` namespace prefix (the prefix is
 *  applied here, so a page cannot accidentally read another library's
 *  key), and `{hole}` placeholders are substituted locally because
 *  hikari's `t()` is a plain lookup. Unknown keys return the last segment
 *  instead of the raw namespaced key: a missing string reads as a design
 *  bug in the console, not as `noa::whatever.thing` on screen. */
export function makeNoaTranslate(rawT: (key: string, fallback?: string) => string): NoaTranslate {
  return (key: string, params?: Record<string, string | number>) => {
    const namespaced = key.startsWith("noa::") ? key : `noa::${key}`;
    const message = rawT(namespaced);
    const text = message === namespaced ? fallbackLabel(key) : message;
    return interpolate(text, params);
  };
}

export function interpolate(text: string, params?: Record<string, string | number>): string {
  if (!params) return text;
  return text.replace(/\{(\w+)\}/g, (match, name: string) => {
    const value = params[name];
    return value === undefined ? match : String(value);
  });
}

function fallbackLabel(key: string): string {
  const segment = key.split(".").pop() ?? key;
  return segment.replace(/[A-Z]/g, (c) => ` ${c.toLowerCase()}`).replace(/^./, (c) => c.toUpperCase());
}

/** Translate with an EXPLICIT fallback, for vocabularies the server names:
 *  an activity kind this build has no string for (one a later server
 *  added) shows `fallback` verbatim -- its raw spelling -- instead of the
 *  key's last segment, which would read as a wrong label rather than as
 *  the thing itself. Reactive to the live locale like `useT`. */
export function useTranslateOr() {
  const { t } = useI18n();
  return (key: string, fallback: string): string => {
    const namespaced = key.startsWith("noa::") ? key : `noa::${key}`;
    const message = t(namespaced);
    return message === namespaced ? fallback : message;
  };
}

/** Composable form: the render-safe translation function plus the active
 *  language. Call it in setup (it reads hikari's reactive locale state, so
 *  a language switch repaints every consumer). */
export function useT() {
  const { t: rawT } = useI18n();
  const t = makeNoaTranslate(rawT);
  return {
    t,
    locale: activeLocale(),
  };
}

/** hikari's setLocale switches the message table but never touches the
 *  document element; the page's language and direction are the host's to
 *  declare (screen readers pick the voice, browsers pick Han glyph variants,
 *  and Arabic lays out right-to-left). */
function applyDocumentLocale(locale: NoaLanguage): void {
  void setLocale(locale);
  if (typeof document === "undefined") return;
  document.documentElement.lang = locale;
  document.documentElement.dir = locale === "ar" ? "rtl" : "ltr";
}

/** Localized relative time ("3 min ago", "刚刚", …).
 *
 *  hikari's `formatRelativeTime` is localized only when it is handed a
 *  translator: without one it prints compact ENGLISH (`3m ago`) inside an
 *  otherwise translated UI. The translator is built from hikari's own
 *  `common.time.*` bundle (it ships one per supported language), and the
 *  named parameter is interpolated here because hikari's `t()` is a plain
 *  lookup. Call in setup; the returned function reads the live locale. */
export function useRelativeTime() {
  const { t } = useI18n();
  return (input: string | number | Date): string =>
    formatRelativeTime(input, (key, fallback, named) => {
      const translated = t(key);
      return interpolate(translated === key ? fallback : translated, named as Record<string, string | number>);
    });
}

/** The active language as a computed ref: hikari's locale state is
 *  reactive, so a picker bound to this repaints the moment a language is
 *  chosen. */
export function useLocale() {
  return computed(() => activeLocale());
}

function safeStorageGet(key: string): string | null {
  try {
    return window.localStorage.getItem(key);
  } catch {
    return null;
  }
}

function safeStorageSet(key: string, value: string): void {
  try {
    window.localStorage.setItem(key, value);
  } catch {
    /* private mode / disabled storage: the language still applies for this
       visit, it just is not remembered. */
  }
}
