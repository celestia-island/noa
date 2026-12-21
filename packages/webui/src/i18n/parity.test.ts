import { describe, expect, it } from "vitest";

import { NOA_LANGUAGES, NOA_LANGUAGE_OPTIONS } from "./index";
import { NOA_MESSAGES } from "./messages";

// The console's translation contract, in one test:
//
//   * every supported language has a table (a half-added language fails),
//   * every table has the SAME key set as English, in the same order,
//     so a new string cannot ship in one language only,
//   * no value is empty or whitespace,
//   * every `{hole}` in an English message appears in the same message of
//     every other language (a translator may not drop or rename a
//     placeholder — that would render `{page}` literally or lose data),
//   * every key carries the `noa::` namespace (the console's flat table is
//     merged into hikari's context, where an unnamespaced key could collide
//     with a library key).
//
// The table is also the SOURCE for the language picker, so the two lists are
// pinned together here.

const HOLE = /\{(\w+)\}/g;

function holes(message: string): string[] {
  return [...message.matchAll(HOLE)].map((match) => match[1] ?? "").sort();
}

function table(locale: string): Record<string, string> {
  const messages = NOA_MESSAGES[locale];
  if (!messages) throw new Error(`no message table for locale ${locale}`);
  return messages;
}

describe("console i18n", () => {
  it("ships exactly the languages the repository documents", () => {
    expect(Object.keys(NOA_MESSAGES).sort()).toEqual([...NOA_LANGUAGES].sort());
    expect(NOA_LANGUAGE_OPTIONS.map((option) => option.code)).toEqual([...NOA_LANGUAGES]);
  });

  it("gives every option a human label", () => {
    for (const option of NOA_LANGUAGE_OPTIONS) {
      expect(option.label.length).toBeGreaterThan(0);
      expect(option.label).not.toBe(option.code);
    }
  });

  it("keys every message into the noa namespace", () => {
    for (const locale of NOA_LANGUAGES) {
      for (const key of Object.keys(table(locale))) {
        expect(key.startsWith("noa::"), `${locale}: ${key}`).toBe(true);
      }
    }
  });

  it("keeps every language's key list identical to English, in order", () => {
    const english = Object.keys(table("en"));
    expect(english.length).toBeGreaterThan(0);
    for (const locale of NOA_LANGUAGES) {
      expect(Object.keys(table(locale)), locale).toEqual(english);
    }
  });

  it("has no empty translation", () => {
    for (const locale of NOA_LANGUAGES) {
      for (const [key, value] of Object.entries(table(locale))) {
        expect(value.trim().length, `${locale}: ${key}`).toBeGreaterThan(0);
      }
    }
  });

  it("preserves every placeholder in every language", () => {
    const english = table("en");
    for (const locale of NOA_LANGUAGES) {
      const translated = table(locale);
      for (const key of Object.keys(english)) {
        expect(holes(translated[key] ?? ""), `${locale}: ${key}`).toEqual(holes(english[key] ?? ""));
      }
    }
  });
});
