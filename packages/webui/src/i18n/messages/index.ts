// The message registry: one flat table per language, merged into hikari's
// locale context. Adding a language means adding a file here AND in
// NOA_LANGUAGES (i18n/index.ts); the parity test fails on a half-added
// language, so the two lists cannot drift.

import ar from "./ar";
import en from "./en";
import es from "./es";
import fr from "./fr";
import ja from "./ja";
import ko from "./ko";
import ru from "./ru";
import zhHans from "./zh-Hans";
import zhHant from "./zh-Hant";

export const NOA_MESSAGES: Record<string, Record<string, string>> = {
  en,
  "zh-Hans": zhHans,
  "zh-Hant": zhHant,
  ja,
  ko,
  fr,
  es,
  ru,
  ar,
};
