import { describe, expect, it } from "vitest";
import {
  DICTIONARIES,
  SUPPORTED_LOCALES,
  normalizeLocale,
  resolveInitialLocale,
  translate,
} from "../i18n";

function extractPlaceholders(value: string): string[] {
  const matches = value.match(/\{[a-zA-Z0-9_]+\}/g) ?? [];
  return [...new Set(matches)].sort();
}

const FORBIDDEN_HYPE_PHRASES = [
  "revolutionize",
  "supercharge",
  "next-gen",
  "ai-powered",
  "blazingly fast",
  "game-changer",
];

const FORBIDDEN_COMPETITOR_TRADEMARKS = [
  "datagrip",
  "dbeaver",
  "tableplus",
  "sequel ace",
  "sequel pro",
  "jetbrains",
  "vs code",
];

describe("4-language i18n parity & locale resolution", () => {
  const enKeys = Object.keys(DICTIONARIES.en).sort();

  it("maintains identical non-empty key sets across en, ja, zh-CN, and es", () => {
    expect(SUPPORTED_LOCALES).toEqual(["en", "ja", "zh-CN", "es"]);
    expect(enKeys.length).toBeGreaterThan(40);

    for (const locale of SUPPORTED_LOCALES) {
      const dict = DICTIONARIES[locale];
      const keys = Object.keys(dict).sort();
      expect(keys, `key mismatch in ${locale}`).toEqual(enKeys);

      for (const key of enKeys) {
        const value = dict[key as keyof typeof dict];
        expect(typeof value, `${locale}.${key} must be string`).toBe("string");
        expect(value.trim().length, `${locale}.${key} must be non-empty`).toBeGreaterThan(0);
      }
    }
  });

  it("matches every interpolation placeholder between en and all translations", () => {
    for (const key of enKeys) {
      const expectedPlaceholders = extractPlaceholders(
        DICTIONARIES.en[key as keyof typeof DICTIONARIES.en],
      );
      for (const locale of SUPPORTED_LOCALES) {
        const actual = extractPlaceholders(
          DICTIONARIES[locale][key as keyof typeof DICTIONARIES.en],
        );
        expect(actual, `placeholder mismatch in ${locale}.${key}`).toEqual(expectedPlaceholders);
      }
    }
  });

  it("contains zero AI-slop hype buzzwords across all locales", () => {
    for (const locale of SUPPORTED_LOCALES) {
      const combined = Object.values(DICTIONARIES[locale]).join("\n").toLowerCase();
      for (const phrase of FORBIDDEN_HYPE_PHRASES) {
        expect(combined, `unexpected hype phrase "${phrase}" in ${locale}`).not.toContain(phrase);
      }
    }
  });

  it("contains zero competitor product or company trademarks across all locales", () => {
    for (const locale of SUPPORTED_LOCALES) {
      const combined = Object.values(DICTIONARIES[locale]).join("\n").toLowerCase();
      for (const mark of FORBIDDEN_COMPETITOR_TRADEMARKS) {
        expect(combined, `unexpected competitor trademark "${mark}" in ${locale}`).not.toContain(
          mark,
        );
      }
    }
  });

  it("interpolates variables cleanly via translate()", () => {
    expect(translate("en", "hero.downloadFor", { os: "Windows", format: "exe" })).toBe(
      "Download for Windows (.exe)",
    );
    expect(translate("ja", "hero.versionLabel", { version: "0.2.0" })).toBe("バージョン 0.2.0");
  });

  it("resolves locale with precedence: ?lang= > stored > navigator > en", () => {
    expect(normalizeLocale("ja-JP")).toBe("ja");
    expect(normalizeLocale("zh-Hans-CN")).toBe("zh-CN");
    expect(normalizeLocale("es-MX")).toBe("es");
    expect(normalizeLocale("fr-FR")).toBeNull();

    expect(
      resolveInitialLocale({
        search: "?lang=ja",
        stored: "es",
        navigatorLanguages: ["zh-CN"],
      }),
    ).toBe("ja");

    expect(
      resolveInitialLocale({
        search: "",
        stored: "zh-CN",
        navigatorLanguages: ["es-ES"],
      }),
    ).toBe("zh-CN");

    expect(
      resolveInitialLocale({
        search: "",
        stored: null,
        navigatorLanguages: ["fr-FR", "es-ES"],
      }),
    ).toBe("es");

    expect(
      resolveInitialLocale({
        search: "?lang=invalid",
        stored: null,
        navigatorLanguages: ["de-DE"],
      }),
    ).toBe("en");
  });
});
