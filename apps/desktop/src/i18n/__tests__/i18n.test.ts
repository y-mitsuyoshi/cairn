import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, describe, expect, it } from "vitest";

import {
  SUPPORTED_LOCALES,
  getLocaleDictionary,
  normalizeLocaleId,
  preloadAllLocales,
  useI18n,
  useI18nStore,
} from "../index";
import { en, type TranslationKey } from "../locales/en";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function extractPlaceholders(text: string): string[] {
  const matches = text.match(/\{[a-zA-Z0-9_]+\}/g) ?? [];
  return [...matches].sort();
}

describe("Round-4 4-Language i18n Parity & Layout Safety", () => {
  beforeAll(async () => {
    await preloadAllLocales();
  });

  afterEach(async () => {
    await useI18nStore.getState().setLocale("en");
  });

  it("maintains 100% key parity, non-empty values, and matching {placeholders} across en, ja, zh-CN, es", () => {
    const enKeys = Object.keys(en).sort() as TranslationKey[];
    expect(SUPPORTED_LOCALES.map((l) => l.id)).toEqual(["en", "ja", "zh-CN", "es"]);

    for (const locale of SUPPORTED_LOCALES) {
      const dict = getLocaleDictionary(locale.id);
      const localeKeys = Object.keys(dict).sort();
      expect(localeKeys).toEqual(enKeys);

      for (const key of enKeys) {
        const val = dict[key];
        expect(val.trim().length, `${locale.id}:${key} must be non-empty`).toBeGreaterThan(0);
        expect(
          extractPlaceholders(val),
          `${locale.id}:${key} placeholder parity mismatch`,
        ).toEqual(extractPlaceholders(en[key]));
      }
    }
  });

  it("keeps compact toolbar/mode labels short enough to prevent 900px overflow across all 4 locales", () => {
    const compactKeys: TranslationKey[] = [
      "header.connections",
      "header.saved",
      "header.history",
      "header.tools",
      "mode.content",
      "mode.structure",
      "mode.relations",
      "mode.info",
      "mode.erDiagram",
      "mode.query",
      "editor.run",
      "editor.format",
      "editor.explain",
      "editor.pinResult",
      "editor.compareResults",
    ];

    for (const locale of SUPPORTED_LOCALES) {
      const dict = getLocaleDictionary(locale.id);
      for (const key of compactKeys) {
        expect(
          dict[key].length,
          `${locale.id}:${key} ("${dict[key]}") should stay concise (<= 22 chars)`,
        ).toBeLessThanOrEqual(22);
      }
    }
  });

  it("normalizes OS/browser locale codes accurately", () => {
    expect(normalizeLocaleId("ja-JP")).toBe("ja");
    expect(normalizeLocaleId("ja")).toBe("ja");
    expect(normalizeLocaleId("zh-Hans-CN")).toBe("zh-CN");
    expect(normalizeLocaleId("zh_CN")).toBe("zh-CN");
    expect(normalizeLocaleId("es-MX")).toBe("es");
    expect(normalizeLocaleId("ES")).toBe("es");
    expect(normalizeLocaleId("fr-FR")).toBeNull();
    expect(normalizeLocaleId(undefined)).toBeNull();
  });

  it("switches UI text and <html lang> live via useI18n without restarting", async () => {
    function SampleLabel() {
      const { locale, t } = useI18n();
      return createElement(
        "div",
        null,
        createElement("span", { "data-testid": "loc" }, locale),
        createElement("span", { "data-testid": "lbl" }, t("header.connections")),
        createElement("span", { "data-testid": "interp" }, t("schema.tablesCount", { count: 7 })),
      );
    }

    const container = document.createElement("div");
    document.body.appendChild(container);
    const root: Root = createRoot(container);

    await act(async () => {
      root.render(createElement(SampleLabel));
    });
    expect(container.textContent).toContain("Connections");
    expect(container.textContent).toContain("7 tables");

    await act(async () => {
      await useI18nStore.getState().setLocale("ja");
    });
    expect(document.documentElement.lang).toBe("ja");
    expect(container.textContent).toContain("接続");
    expect(container.textContent).toContain("7 テーブル");

    await act(async () => {
      await useI18nStore.getState().setLocale("zh-CN");
    });
    expect(document.documentElement.lang).toBe("zh-CN");
    expect(container.textContent).toContain("连接");

    await act(async () => {
      await useI18nStore.getState().setLocale("es");
    });
    expect(document.documentElement.lang).toBe("es");
    expect(container.textContent).toContain("Conexiones");

    await act(async () => {
      root.unmount();
    });
    container.remove();
  });
});
