import { en } from "./en";
import { es } from "./es";
import { ja } from "./ja";
import type { Locale, MessageKey, Messages } from "./types";
import { zhCN } from "./zh-CN";

export type { Locale, MessageKey, Messages };

export const LOCALE_STORAGE_KEY = "cairn-web-lang";

export const SUPPORTED_LOCALES: readonly Locale[] = ["en", "ja", "zh-CN", "es"] as const;

export const LOCALE_LABELS: Readonly<Record<Locale, string>> = {
  en: "EN",
  ja: "日本語",
  "zh-CN": "中文",
  es: "ES",
};

export const DICTIONARIES: Readonly<Record<Locale, Messages>> = {
  en,
  ja,
  "zh-CN": zhCN,
  es,
};

/**
 * Normalize an arbitrary BCP-47 language tag (e.g. `ja-JP`, `zh-Hans`, `es-MX`) to one of our 4 locales.
 */
export function normalizeLocale(raw: string | null | undefined): Locale | null {
  if (!raw) return null;
  const trimmed = raw.trim().toLowerCase();
  if (!trimmed) return null;
  if (trimmed === "ja" || trimmed.startsWith("ja-")) return "ja";
  if (trimmed === "zh" || trimmed.startsWith("zh-")) return "zh-CN";
  if (trimmed === "es" || trimmed.startsWith("es-")) return "es";
  if (trimmed === "en" || trimmed.startsWith("en-")) return "en";
  return null;
}

/**
 * Resolve initial locale with precedence:
 * 1. URL `?lang=` parameter
 * 2. Persisted `localStorage` preference
 * 3. Browser `navigator.languages` / `navigator.language`
 * 4. `"en"` fallback
 */
export function resolveInitialLocale(options?: {
  search?: string | undefined;
  stored?: string | null | undefined;
  navigatorLanguages?: readonly string[] | undefined;
}): Locale {
  const search =
    options?.search !== undefined
      ? options.search
      : typeof window !== "undefined"
        ? window.location.search
        : "";

  if (search) {
    const params = new URLSearchParams(search);
    const fromQuery = normalizeLocale(params.get("lang"));
    if (fromQuery) return fromQuery;
  }

  let stored = options?.stored;
  if (stored === undefined && typeof window !== "undefined") {
    try {
      stored = window.localStorage.getItem(LOCALE_STORAGE_KEY);
    } catch {
      stored = null;
    }
  }
  const fromStorage = normalizeLocale(stored);
  if (fromStorage) return fromStorage;

  const langs =
    options?.navigatorLanguages ??
    (typeof navigator !== "undefined"
      ? navigator.languages && navigator.languages.length > 0
        ? navigator.languages
        : navigator.language
          ? [navigator.language]
          : []
      : []);

  for (const candidate of langs) {
    const matched = normalizeLocale(candidate);
    if (matched) return matched;
  }

  return "en";
}

export function applyLocaleToDocument(locale: Locale): void {
  if (typeof document !== "undefined") {
    document.documentElement.lang = locale;
    document.title = DICTIONARIES[locale]["meta.title"];
  }
  if (typeof window !== "undefined") {
    try {
      window.localStorage.setItem(LOCALE_STORAGE_KEY, locale);
    } catch {
      // Ignore storage failures in restricted contexts.
    }
    try {
      const url = new URL(window.location.href);
      if (url.searchParams.has("lang")) {
        url.searchParams.set("lang", locale);
        window.history.replaceState(null, "", url.toString());
      }
    } catch {
      // Ignore history API restrictions in jsdom/file origins.
    }
  }
}

export function translate(
  locale: Locale,
  key: MessageKey,
  vars?: Readonly<Record<string, string | number>>,
): string {
  const template = DICTIONARIES[locale][key];
  if (!vars) return template;
  return template.replace(/\{([a-zA-Z0-9_]+)\}/g, (match, name: string) => {
    const value = vars[name];
    return value !== undefined ? String(value) : match;
  });
}
