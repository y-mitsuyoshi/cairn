import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "../App";
import { DATABASE_GROUPS, TOTAL_SUPPORTED_DATABASES } from "../data/databases";
import {
  FALLBACK_MANIFEST,
  HOMEBREW_INSTALL_CMD,
  MACOS_CURL_INSTALL_CMD,
  MACOS_XATTR_CMD,
  fetchDownloadsManifest,
  getSafeChecksumsHref,
  getSafeDownloadHref,
  getSafeExternalHttpsUrl,
  isSafeManifestUrl,
  sanitizeManifest,
  type DownloadsManifest,
} from "../lib/downloads";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const SIGNED_MANIFEST: DownloadsManifest = {
  ...FALLBACK_MANIFEST,
  version: "0.2.0",
  tag: "v0.2.0",
  microsoftStoreUrl: undefined,
  platforms: {
    ...FALLBACK_MANIFEST.platforms,
    "windows-x64-nsis": {
      ...FALLBACK_MANIFEST.platforms["windows-x64-nsis"]!,
      sizeBytes: 28_500_000,
      sha256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
    },
  },
};

function setSelectValue(select: HTMLSelectElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")?.set;
  setter?.call(select, value);
  select.dispatchEvent(new Event("change", { bubbles: true }));
}

describe("cairn Landing Page (App.tsx)", () => {
  let container: HTMLDivElement;
  let root: Root;

  beforeEach(() => {
    window.localStorage.clear();
    document.documentElement.classList.remove("dark");
    document.documentElement.lang = "en";
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(() => {
    act(() => {
      root.unmount();
    });
    container.remove();
  });

  it("renders the OS-detected hero download CTA, version, file size, and SHA-256 copy button", () => {
    act(() => {
      root.render(
        <App
          initialLocale="en"
          initialTheme="light"
          initialOs="windows"
          initialManifest={SIGNED_MANIFEST}
          skipManifestFetch
        />,
      );
    });

    const cta = container.querySelector<HTMLAnchorElement>('[data-testid="primary-download-cta"]');
    expect(cta).not.toBeNull();
    expect(cta?.getAttribute("href")).toBe("/download/cairn-windows-x64-setup.exe");
    expect(cta?.textContent).toContain("Download for Windows (.exe)");

    expect(container.textContent).toContain("Version 0.2.0");
    expect(container.textContent).toContain("27.2 MB");
    expect(container.textContent).toContain("Windows 10 / 11 (64-bit)");

    const shaBtn = container.querySelector<HTMLButtonElement>('[data-testid="primary-copy-sha256"]');
    expect(shaBtn).not.toBeNull();
    expect(shaBtn?.textContent).toContain("Copy SHA-256");
  });

  it("switches language to ja and synchronizes document.documentElement.lang", () => {
    act(() => {
      root.render(
        <App
          initialLocale="en"
          initialTheme="light"
          initialOs="macos"
          initialManifest={FALLBACK_MANIFEST}
          skipManifestFetch
        />,
      );
    });

    const select = container.querySelector<HTMLSelectElement>("#cairn-lang-select");
    expect(select).not.toBeNull();
    expect(container.textContent).toContain("One fast desktop client for all your databases.");

    act(() => {
      setSelectValue(select!, "ja");
    });

    expect(document.documentElement.lang).toBe("ja");
    expect(container.textContent).toContain("SQL も NoSQL も、ひとつの軽快なアプリで。");
    expect(container.textContent).toContain("Homebrew で入れる");
    expect(container.textContent).toContain(".dmg を直接ダウンロード");
  });

  it("toggles between light and dark themes and updates html.dark class", () => {
    act(() => {
      root.render(
        <App
          initialLocale="en"
          initialTheme="light"
          initialOs="linux"
          initialManifest={FALLBACK_MANIFEST}
          skipManifestFetch
        />,
      );
    });

    expect(document.documentElement.classList.contains("dark")).toBe(false);
    const toggle = container.querySelector<HTMLButtonElement>('[data-testid="theme-toggle"]');
    expect(toggle).not.toBeNull();

    act(() => {
      toggle!.click();
    });

    expect(document.documentElement.classList.contains("dark")).toBe(true);
    expect(window.localStorage.getItem("cairn-web-theme")).toBe("dark");

    act(() => {
      toggle!.click();
    });

    expect(document.documentElement.classList.contains("dark")).toBe(false);
    expect(window.localStorage.getItem("cairn-web-theme")).toBe("light");
  });

  it("lists all 26 supported databases cleanly across 4 categories", () => {
    expect(TOTAL_SUPPORTED_DATABASES).toBe(26);
    expect(DATABASE_GROUPS).toHaveLength(4);

    act(() => {
      root.render(
        <App
          initialLocale="en"
          initialTheme="light"
          initialOs="windows"
          initialManifest={FALLBACK_MANIFEST}
          skipManifestFetch
        />,
      );
    });

    const allEngines = DATABASE_GROUPS.flatMap((group) => group.engines);
    expect(allEngines).toHaveLength(26);
    for (const engine of allEngines) {
      expect(container.textContent, `missing database ${engine.name}`).toContain(engine.name);
    }

    for (const newEngine of [
      "Oracle",
      "DuckDB",
      "Snowflake",
      "Amazon Athena",
      "Azure Cosmos DB",
      "Cloud Firestore",
    ]) {
      expect(container.textContent, `missing v0.2.0 database ${newEngine}`).toContain(newEngine);
    }

    // Verify interactive workspace preview tabs (SQL -> ER Diagram -> Document & KV)
    const erTab = container.querySelector<HTMLButtonElement>('[data-testid="preview-tab-er"]');
    expect(erTab).not.toBeNull();
    act(() => {
      erTab!.click();
    });
    expect(container.textContent).toContain("4 tables");
    expect(container.textContent).toContain("order_items");

    const nosqlTab = container.querySelector<HTMLButtonElement>('[data-testid="preview-tab-nosql"]');
    expect(nosqlTab).not.toBeNull();
    act(() => {
      nosqlTab!.click();
    });
    expect(container.textContent).toContain("Extended JSON");
    expect(container.textContent).toContain("session:usr_4192");

    // Verify database category filters narrow list cleanly across categories
    const analyticalFilter = container.querySelector<HTMLButtonElement>(
      '[data-testid="db-filter-analytical"]',
    );
    expect(analyticalFilter).not.toBeNull();
    act(() => {
      analyticalFilter!.click();
    });
    expect(container.textContent).toContain("DuckDB");
    expect(container.textContent).toContain("Snowflake");
    expect(container.textContent).toContain("Amazon Athena");

    const documentFilter = container.querySelector<HTMLButtonElement>(
      '[data-testid="db-filter-document"]',
    );
    expect(documentFilter).not.toBeNull();
    act(() => {
      documentFilter!.click();
    });
    expect(container.textContent).toContain("Azure Cosmos DB");
    expect(container.textContent).toContain("Cloud Firestore");

    const kvFilter = container.querySelector<HTMLButtonElement>('[data-testid="db-filter-keyValue"]');
    expect(kvFilter).not.toBeNull();
    act(() => {
      kvFilter!.click();
    });
    expect(container.textContent).toContain("Redis");
    expect(container.textContent).toContain("Memcached");
  });

  it("renders Cloud Native IAM & Cloud Explorer in en and ja without hardcoded DB counts in headlines", () => {
    act(() => {
      root.render(
        <App
          initialLocale="en"
          initialTheme="light"
          initialOs="windows"
          initialManifest={FALLBACK_MANIFEST}
          skipManifestFetch
        />,
      );
    });

    const cloudCard = container.querySelector<HTMLElement>('[data-testid="feature-cloud-iam"]');
    expect(cloudCard).not.toBeNull();
    expect(cloudCard?.textContent).toContain("Cloud Native IAM & Cloud Explorer");
    expect(cloudCard?.textContent).toContain("~/.aws/config");
    expect(cloudCard?.textContent).toContain("AWS SSO");
    expect(cloudCard?.textContent).toContain("ADC");
    expect(cloudCard?.textContent).toContain("Entra ID");
    expect(cloudCard?.textContent).toContain("Air-Gapped");

    for (const heading of Array.from(container.querySelectorAll("h1, h2, h3"))) {
      expect(heading.textContent, `hardcoded DB count in en heading: ${heading.textContent}`).not.toMatch(
        /\b(20|26)\b/,
      );
    }

    const select = container.querySelector<HTMLSelectElement>("#cairn-lang-select");
    expect(select).not.toBeNull();
    act(() => {
      setSelectValue(select!, "ja");
    });

    expect(cloudCard?.textContent).toContain("クラウドネイティブ IAM 認証と Cloud Explorer");
    expect(cloudCard?.textContent).toContain("~/.aws/config");
    expect(cloudCard?.textContent).toContain("AWS SSO");
    expect(cloudCard?.textContent).toContain("ADC");
    expect(cloudCard?.textContent).toContain("Entra ID");
    expect(cloudCard?.textContent).toContain("Air-Gapped");

    for (const heading of Array.from(container.querySelectorAll("h1, h2, h3"))) {
      expect(heading.textContent, `hardcoded DB count in ja heading: ${heading.textContent}`).not.toMatch(
        /\b(20|26)\b/,
      );
    }
  });

  it("renders Data Grid & Insights, Schema Diff & SQL Intelligence, and Console workflow cleanly in en and ja with balanced 2-column grid and zero hardcoded counts", () => {
    act(() => {
      root.render(
        <App
          initialLocale="en"
          initialTheme="light"
          initialOs="windows"
          initialManifest={FALLBACK_MANIFEST}
          skipManifestFetch
        />,
      );
    });

    const secondaryGrid = container.querySelector<HTMLElement>(
      '[data-testid="features-secondary-grid"]',
    );
    expect(secondaryGrid).not.toBeNull();
    expect(secondaryGrid?.children.length).toBe(6);
    expect(secondaryGrid!.children.length % 2).toBe(0);

    const gridInsights = container.querySelector<HTMLElement>(
      '[data-testid="feature-grid-insights"]',
    );
    expect(gridInsights?.textContent).toContain("Data Grid & Insights");
    expect(gridInsights?.textContent).toContain("Single-Record Inspector");
    expect(gridInsights?.textContent).toContain("Visual Query Builder");
    expect(gridInsights?.textContent).toContain("Import Wizard");
    expect(gridInsights?.textContent).toContain("Mock Data Generator");
    expect(gridInsights?.textContent).toContain("Sum/Avg/Min/Max");
    expect(gridInsights?.textContent).toContain("Result Set Diff");
    expect(gridInsights?.textContent).toContain(".xlsx");
    expect(gridInsights?.textContent).toContain("Markdown");

    const schemaSql = container.querySelector<HTMLElement>('[data-testid="feature-schema-sql"]');
    expect(schemaSql?.textContent).toContain("Schema Diff & SQL Intelligence");
    expect(schemaSql?.textContent).toContain("Views, Routines, and Triggers");
    expect(schemaSql?.textContent).toContain("Expand *");
    expect(schemaSql?.textContent).toContain(":param");
    expect(schemaSql?.textContent).toContain("Live Templates");
    expect(schemaSql?.textContent).toContain(".xlsx");

    const consoleWorkflow = container.querySelector<HTMLElement>(
      '[data-testid="feature-console-workflow"]',
    );
    expect(consoleWorkflow?.textContent).toContain("Smart Run");
    expect(consoleWorkflow?.textContent).toContain("Notebook");
    expect(consoleWorkflow?.textContent).toContain("Local History");
    expect(consoleWorkflow?.textContent).toContain("Session Activity Monitor");

    const aiByok = container.querySelector<HTMLElement>('[data-testid="feature-ai-byok"]');
    expect(aiByok?.textContent).toContain("MCP");
    expect(aiByok?.textContent).toContain("Antigravity");
    expect(aiByok?.textContent).toContain("Gemini");
    expect(aiByok?.textContent).toContain("Claude");
    expect(aiByok?.textContent).toContain("ChatGPT");
    expect(aiByok?.textContent).toContain("stdio");
    expect(aiByok?.textContent).toContain("127.0.0.1");
    expect(aiByok?.textContent).toContain("Read-Only");
    expect(aiByok?.textContent).toContain("Cmd/Ctrl+I");
    expect(aiByok?.textContent).toContain("Index Advisor");
    expect(aiByok?.textContent).toContain("Migration Review");
    expect(aiByok?.textContent).toContain("0 rows sent");
    expect(aiByok?.textContent).toContain("permission guardrails");

    for (const heading of Array.from(container.querySelectorAll("h1, h2, h3"))) {
      expect(heading.textContent, `hardcoded DB count in en heading: ${heading.textContent}`).not.toMatch(
        /\b(20|26)\b/,
      );
    }

    const select = container.querySelector<HTMLSelectElement>("#cairn-lang-select");
    expect(select).not.toBeNull();
    act(() => {
      setSelectValue(select!, "ja");
    });

    expect(gridInsights?.textContent).toContain("データグリッドと即席インサイト");
    expect(gridInsights?.textContent).toContain("Visual Query Builder");
    expect(gridInsights?.textContent).toContain("Sum/Avg/Min/Max");
    expect(schemaSql?.textContent).toContain("スキーマ差分と SQL インテリジェンス");
    expect(schemaSql?.textContent).toContain("Expand *");
    expect(schemaSql?.textContent).toContain(":param");
    expect(schemaSql?.textContent).toContain("Live Templates");
    expect(schemaSql?.textContent).toContain(".xlsx");
    expect(consoleWorkflow?.textContent).toContain("Smart Run");
    expect(consoleWorkflow?.textContent).toContain("Notebook");
    expect(consoleWorkflow?.textContent).toContain("Local History");
    expect(consoleWorkflow?.textContent).toContain("Session Activity Monitor");
    expect(aiByok?.textContent).toContain("MCP");
    expect(aiByok?.textContent).toContain("Antigravity");
    expect(aiByok?.textContent).toContain("Gemini");
    expect(aiByok?.textContent).toContain("Claude");
    expect(aiByok?.textContent).toContain("ChatGPT");
    expect(aiByok?.textContent).toContain("stdio");
    expect(aiByok?.textContent).toContain("127.0.0.1");
    expect(aiByok?.textContent).toContain("読み取り専用");
    expect(aiByok?.textContent).toContain("Cmd/Ctrl+I");
    expect(aiByok?.textContent).toContain("Index Advisor");
    expect(aiByok?.textContent).toContain("Migration Review");
    expect(aiByok?.textContent).toContain("権限ガード");

    for (const heading of Array.from(container.querySelectorAll("h1, h2, h3"))) {
      expect(heading.textContent, `hardcoded DB count in ja heading: ${heading.textContent}`).not.toMatch(
        /\b(20|26)\b/,
      );
    }
  });

  it("renders Trademark Non-Affiliation Disclaimer with TRADEMARKS.md link and zero competitor trademarks", () => {
    act(() => {
      root.render(
        <App
          initialLocale="en"
          initialTheme="light"
          initialOs="windows"
          initialManifest={FALLBACK_MANIFEST}
          skipManifestFetch
        />,
      );
    });

    const notice = container.querySelector<HTMLElement>('[data-testid="footer-trademark-notice"]');
    expect(notice).not.toBeNull();
    expect(notice?.textContent).toContain("trademarks of their respective owners");
    expect(notice?.textContent).toContain("not affiliated with or endorsed by them");
    const trademarksLink = notice?.querySelector<HTMLAnchorElement>('a[href$="/blob/main/TRADEMARKS.md"]');
    expect(trademarksLink).not.toBeNull();

    const forbiddenMarks = [
      "datagrip",
      "dbeaver",
      "tableplus",
      "sequel ace",
      "sequel pro",
      "jetbrains",
      "vs code",
    ];
    const checkNoCompetitorMarks = (localeLabel: string) => {
      const rendered = (container.textContent ?? "").toLowerCase();
      for (const mark of forbiddenMarks) {
        expect(rendered, `competitor trademark "${mark}" leaked in ${localeLabel}`).not.toContain(
          mark,
        );
      }
      for (const heading of Array.from(container.querySelectorAll("h1, h2, h3"))) {
        expect(
          heading.textContent,
          `hardcoded DB count in ${localeLabel} heading: ${heading.textContent}`,
        ).not.toMatch(/\b(20|26)\b/);
      }
    };

    checkNoCompetitorMarks("en");

    // Verify zero third-party filled brand logo SVGs (Octocat etc.) are rendered
    const filledBrandSvgs = Array.from(container.querySelectorAll('svg[fill="currentColor"]'));
    expect(filledBrandSvgs).toHaveLength(0);

    const select = container.querySelector<HTMLSelectElement>("#cairn-lang-select");
    expect(select).not.toBeNull();
    act(() => {
      setSelectValue(select!, "ja");
    });

    expect(notice?.textContent).toContain("商標または登録商標");
    expect(notice?.textContent).toContain("提携・承認関係にはありません");
    expect(notice?.querySelector('a[href$="/blob/main/TRADEMARKS.md"]')).not.toBeNull();
    checkNoCompetitorMarks("ja");

    act(() => {
      setSelectValue(select!, "zh-CN");
    });
    checkNoCompetitorMarks("zh-CN");
    expect(container.querySelector('[data-testid="feature-ai-byok"]')?.textContent).toContain(
      "Cmd/Ctrl+I",
    );

    act(() => {
      setSelectValue(select!, "es");
    });
    checkNoCompetitorMarks("es");
    expect(container.querySelector('[data-testid="feature-ai-byok"]')?.textContent).toContain(
      "Cmd/Ctrl+I",
    );
  });

  it("shows Microsoft Store CTA alongside direct .exe for Windows when microsoftStoreUrl is valid and rejects unsafe URLs", () => {
    const storeManifest: DownloadsManifest = {
      ...SIGNED_MANIFEST,
      microsoftStoreUrl: "https://apps.microsoft.com/detail/9NTESTCAIRN0",
    };

    act(() => {
      root.render(
        <App
          key="store-valid"
          initialLocale="ja"
          initialTheme="light"
          initialOs="windows"
          initialManifest={storeManifest}
          skipManifestFetch
        />,
      );
    });

    const storeCta = container.querySelector<HTMLAnchorElement>('[data-testid="primary-store-cta"]');
    expect(storeCta).not.toBeNull();
    expect(storeCta?.getAttribute("href")).toBe("https://apps.microsoft.com/detail/9NTESTCAIRN0");
    expect(storeCta?.textContent).toContain("Microsoft Store から入手");

    const directCta = container.querySelector<HTMLAnchorElement>(
      '[data-testid="primary-download-cta"]',
    );
    expect(directCta).not.toBeNull();
    expect(directCta?.getAttribute("href")).toBe("/download/cairn-windows-x64-setup.exe");
    expect(directCta?.textContent).toContain("直接 .exe を落とす");
    expect(container.textContent).toContain("Windows（Microsoft Store）");

    // Unsafe non-Microsoft URL must be ignored (falls back to direct .exe primary CTA)
    const unsafeManifest: DownloadsManifest = {
      ...SIGNED_MANIFEST,
      microsoftStoreUrl: "javascript:alert(1)",
    };
    act(() => {
      root.render(
        <App
          key="store-unsafe"
          initialLocale="en"
          initialTheme="light"
          initialOs="windows"
          initialManifest={unsafeManifest}
          skipManifestFetch
        />,
      );
    });
    expect(container.querySelector('[data-testid="primary-store-cta"]')).toBeNull();
    expect(
      container.querySelector('[data-testid="primary-download-cta"]')?.textContent,
    ).toContain("Download for Windows (.exe)");
  });

  it("renders macOS Homebrew command pill in Hero and copies exact command via clipboard", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    const originalClipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });

    try {
      act(() => {
        root.render(
          <App
            initialLocale="en"
            initialTheme="light"
            initialOs="macos"
            initialManifest={FALLBACK_MANIFEST}
            skipManifestFetch
          />,
        );
      });

      const heroCopyBtn = container.querySelector<HTMLButtonElement>(
        '[data-testid="hero-homebrew-copy"]',
      );
      expect(heroCopyBtn).not.toBeNull();
      expect(heroCopyBtn?.textContent).toContain("Copy");

      const heroSection = container.querySelector("#top");
      expect(heroSection?.textContent).toContain(HOMEBREW_INSTALL_CMD);
      expect(heroSection?.textContent).toContain("Install via Homebrew");

      await act(async () => {
        heroCopyBtn!.click();
      });

      expect(writeText).toHaveBeenCalledTimes(1);
      expect(writeText).toHaveBeenCalledWith(
        "brew install --cask y-mitsuyoshi/cairn/cairn",
      );
      expect(HOMEBREW_INSTALL_CMD).not.toContain("--no-quarantine");
      expect(heroCopyBtn?.textContent).toContain("Copied");
    } finally {
      if (originalClipboard) {
        Object.defineProperty(navigator, "clipboard", originalClipboard);
      } else {
        Reflect.deleteProperty(navigator, "clipboard");
      }
    }
  });

  it("renders Homebrew install bar in Downloads across locales even for non-macOS visitors", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    const originalClipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });

    try {
      act(() => {
        root.render(
          <App
            key="downloads-brew-en"
            initialLocale="en"
            initialTheme="light"
            initialOs="windows"
            initialManifest={FALLBACK_MANIFEST}
            skipManifestFetch
          />,
        );
      });

      // Hero pill is macOS-only, while Downloads bar is always shown
      expect(container.querySelector('[data-testid="hero-homebrew-copy"]')).toBeNull();
      const downloadsSection = container.querySelector("#downloads");
      expect(downloadsSection?.textContent).toContain(HOMEBREW_INSTALL_CMD);
      expect(downloadsSection?.textContent).toContain("Install via Homebrew");

      const enCopyBtn = container.querySelector<HTMLButtonElement>(
        '[data-testid="downloads-homebrew-copy"]',
      );
      expect(enCopyBtn).not.toBeNull();
      expect(enCopyBtn?.textContent).toContain("Copy");

      await act(async () => {
        enCopyBtn!.click();
      });
      expect(writeText).toHaveBeenCalledWith(HOMEBREW_INSTALL_CMD);
      expect(enCopyBtn?.textContent).toContain("Copied");

      // Switch locale to ja and verify localized Homebrew copy and command
      const select = container.querySelector<HTMLSelectElement>("#cairn-lang-select");
      expect(select).not.toBeNull();
      act(() => {
        setSelectValue(select!, "ja");
      });

      expect(downloadsSection?.textContent).toContain("Homebrew で入れる");
      expect(downloadsSection?.textContent).toContain(HOMEBREW_INSTALL_CMD);
      expect(
        container.querySelector('[data-testid="downloads-homebrew-copy"]')?.textContent,
      ).toContain("コピー済み");
    } finally {
      if (originalClipboard) {
        Object.defineProperty(navigator, "clipboard", originalClipboard);
      } else {
        Reflect.deleteProperty(navigator, "clipboard");
      }
    }
  });

  it("supports macOS curl 1-liner tab, inspect link, and post-click .dmg First-Launch Guide modal", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    const originalClipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });

    try {
      act(() => {
        root.render(
          <App
            initialLocale="ja"
            initialTheme="light"
            initialOs="macos"
            initialManifest={FALLBACK_MANIFEST}
            skipManifestFetch
          />,
        );
      });

      // Switch to curl (No Homebrew) tab in Hero
      const curlTab = container.querySelector<HTMLButtonElement>('[data-testid="hero-macos-tab-curl"]');
      expect(curlTab).not.toBeNull();
      act(() => {
        curlTab!.click();
      });

      const heroSection = container.querySelector("#top");
      expect(heroSection?.textContent).toContain(MACOS_CURL_INSTALL_CMD);
      const inspectLink = container.querySelector<HTMLAnchorElement>(
        '[data-testid="hero-inspect-install-script"]',
      );
      expect(inspectLink).not.toBeNull();
      expect(inspectLink?.getAttribute("href")).toBe("/install.sh");

      const copyBtn = container.querySelector<HTMLButtonElement>('[data-testid="hero-homebrew-copy"]');
      await act(async () => {
        copyBtn!.click();
      });
      expect(writeText).toHaveBeenCalledWith(MACOS_CURL_INSTALL_CMD);

      // Click direct .dmg link -> opens First-Launch Guide modal immediately
      expect(container.querySelector('[data-testid="mac-dmg-guide-modal"]')).toBeNull();
      const dmgLink = container.querySelector<HTMLAnchorElement>('[data-testid="primary-download-cta"]');
      expect(dmgLink).not.toBeNull();
      act(() => {
        dmgLink!.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
      });

      const modal = container.querySelector<HTMLElement>('[data-testid="mac-dmg-guide-modal"]');
      expect(modal).not.toBeNull();
      expect(modal?.textContent).toContain("macOS での .dmg 初回起動ガイド");
      expect(modal?.textContent).toContain("このまま開く");
      expect(modal?.textContent).toContain(MACOS_XATTR_CMD);

      const xattrCopyBtn = container.querySelector<HTMLButtonElement>(
        '[data-testid="dmg-guide-copy-xattr"]',
      );
      expect(xattrCopyBtn).not.toBeNull();
      await act(async () => {
        xattrCopyBtn!.click();
      });
      expect(writeText).toHaveBeenCalledWith(MACOS_XATTR_CMD);

      // Close modal cleanly via Done button
      const closeBtn = container.querySelector<HTMLButtonElement>('[data-testid="dmg-guide-close"]');
      expect(closeBtn).not.toBeNull();
      act(() => {
        closeBtn!.click();
      });
      expect(container.querySelector('[data-testid="mac-dmg-guide-modal"]')).toBeNull();
    } finally {
      if (originalClipboard) {
        Object.defineProperty(navigator, "clipboard", originalClipboard);
      } else {
        Reflect.deleteProperty(navigator, "clipboard");
      }
    }
  });

  it("ships up-to-date v0.3.1 FALLBACK_MANIFEST with Microsoft Store URL and preserves OS badge for Linux/macOS", () => {
    expect(FALLBACK_MANIFEST.version).toBe("0.3.1");
    expect(FALLBACK_MANIFEST.tag).toBe("v0.3.1");
    expect(FALLBACK_MANIFEST.microsoftStoreUrl).toBe(
      "https://apps.microsoft.com/detail/9NBF1X9TBDKD",
    );

    act(() => {
      root.render(
        <App
          initialLocale="en"
          initialTheme="light"
          initialOs="linux"
          initialManifest={FALLBACK_MANIFEST}
          skipManifestFetch
        />,
      );
    });

    const downloadsSection = container.querySelector("#downloads");
    expect(downloadsSection?.textContent).toContain("For your OS");
    expect(downloadsSection?.textContent).toContain("Debian / Ubuntu (.deb)");
  });

  it("validates manifest URLs strictly and never renders unsafe href schemes in the DOM", async () => {
    // Direct URL validator unit checks
    expect(isSafeManifestUrl("https://github.com/y-mitsuyoshi/cairn/releases/tag/v0.3.0")).toBe(
      true,
    );
    expect(isSafeManifestUrl("/download/cairn-windows-x64-setup.exe")).toBe(true);
    expect(isSafeManifestUrl("/download/cairn-macos-arm64.dmg?channel=beta")).toBe(true);
    expect(
      isSafeManifestUrl("/SHA256SUMS.txt", { allowChecksumsRelative: true }),
    ).toBe(true);

    const dangerousUrls = [
      "javascript:alert(1)",
      "JAVASCRIPT:alert(1)",
      " \tjavascript:alert(1)",
      "data:text/html;base64,PHNjcmlwdD5hbGVydCgxKTwvc2NyaXB0Pg==",
      "http://github.com/y-mitsuyoshi/cairn/releases/download/v0.3.0/cairn-windows-x64-setup.exe",
      "//evil.example/cairn-windows-x64-setup.exe",
      "https://user:pass@evil.example/cairn-windows-x64-setup.exe",
      "vbscript:msgbox(1)",
      "file:///etc/passwd",
      "/download/../etc/passwd",
      "/download/cairn-windows-x64-setup.exe?channel=evil",
      "/not-download/payload.exe",
    ];
    for (const bad of dangerousUrls) {
      expect(isSafeManifestUrl(bad), `isSafeManifestUrl should reject ${bad}`).toBe(false);
      expect(
        getSafeDownloadHref(bad, "cairn-windows-x64-setup.exe"),
        `getSafeDownloadHref fallback for ${bad}`,
      ).toBe("/download/cairn-windows-x64-setup.exe");
      expect(getSafeChecksumsHref(bad), `getSafeChecksumsHref fallback for ${bad}`).toBe(
        "/SHA256SUMS.txt",
      );
      expect(
        getSafeExternalHttpsUrl(bad, "https://github.com/y-mitsuyoshi/cairn/releases"),
        `getSafeExternalHttpsUrl fallback for ${bad}`,
      ).toBe("https://github.com/y-mitsuyoshi/cairn/releases");
    }

    // Build a poisoned manifest with every dangerous URL class
    const poisonedManifest: DownloadsManifest = {
      ...FALLBACK_MANIFEST,
      repository: "evil/../../escape",
      releaseNotesUrl: "javascript:alert('notes')",
      checksumsUrl: "data:text/html,<script>alert(1)</script>",
      microsoftStoreUrl: "http://apps.microsoft.com/detail/insecure",
      platforms: {
        "windows-x64-nsis": {
          ...FALLBACK_MANIFEST.platforms["windows-x64-nsis"]!,
          url: "javascript:alert('nsis')",
          versionedUrl: "//evil.example/cairn-windows-x64-setup.exe",
        },
        "windows-x64-msi": {
          ...FALLBACK_MANIFEST.platforms["windows-x64-msi"]!,
          url: "//evil.example/cairn-windows-x64.msi",
        },
        "macos-arm64-dmg": {
          ...FALLBACK_MANIFEST.platforms["macos-arm64-dmg"]!,
          url: "http://evil.example/cairn-macos-arm64.dmg",
        },
        "linux-x64-deb": {
          ...FALLBACK_MANIFEST.platforms["linux-x64-deb"]!,
          url: "data:application/octet-stream,evil",
        },
        "linux-x64-appimage": {
          ...FALLBACK_MANIFEST.platforms["linux-x64-appimage"]!,
          url: "vbscript:evil",
        },
      },
    };

    const sanitized = sanitizeManifest(poisonedManifest);
    expect(sanitized.repository).toBe("y-mitsuyoshi/cairn");
    expect(sanitized.releaseNotesUrl).toBe("https://github.com/y-mitsuyoshi/cairn/releases");
    expect(sanitized.checksumsUrl).toBe("/SHA256SUMS.txt");
    expect(sanitized.microsoftStoreUrl).toBeUndefined();
    expect(sanitized.platforms["windows-x64-nsis"]?.url).toBe(
      "/download/cairn-windows-x64-setup.exe",
    );

    // Render poisoned manifest directly (bypassing fetchDownloadsManifest) to verify render-time defense-in-depth
    act(() => {
      root.render(
        <App
          key="poisoned-render"
          initialLocale="en"
          initialTheme="light"
          initialOs="windows"
          initialManifest={poisonedManifest}
          skipManifestFetch
        />,
      );
    });

    const anchors = Array.from(container.querySelectorAll<HTMLAnchorElement>("a[href]"));
    expect(anchors.length).toBeGreaterThan(5);
    for (const anchor of anchors) {
      const href = anchor.getAttribute("href") ?? "";
      const isAllowed =
        href.startsWith("#") ||
        href.startsWith("/download/") ||
        href === "/SHA256SUMS.txt" ||
        href === "/install.sh" ||
        href.startsWith("https://");
      expect(isAllowed, `rendered unsafe anchor href="${href}"`).toBe(true);
      expect(href.toLowerCase()).not.toContain("javascript:");
      expect(href.toLowerCase()).not.toContain("data:");
      expect(href.toLowerCase()).not.toContain("vbscript:");
      expect(href.startsWith("//"), `protocol-relative href="${href}"`).toBe(false);
      expect(href.startsWith("http://"), `insecure http href="${href}"`).toBe(false);
    }

    const primaryCta = container.querySelector<HTMLAnchorElement>(
      '[data-testid="primary-download-cta"]',
    );
    expect(primaryCta?.getAttribute("href")).toBe("/download/cairn-windows-x64-setup.exe");

    // Verify fetchDownloadsManifest also sanitizes API responses
    const fetchSpy = vi.spyOn(globalThis, "fetch").mockResolvedValue(
      new Response(JSON.stringify(poisonedManifest), {
        status: 200,
        headers: { "Content-Type": "application/json" },
      }),
    );
    try {
      const loaded = await fetchDownloadsManifest();
      expect(loaded.repository).toBe("y-mitsuyoshi/cairn");
      expect(loaded.releaseNotesUrl).toBe("https://github.com/y-mitsuyoshi/cairn/releases");
      expect(loaded.checksumsUrl).toBe("/SHA256SUMS.txt");
      expect(loaded.platforms["windows-x64-nsis"]?.url).toBe(
        "/download/cairn-windows-x64-setup.exe",
      );
      expect(loaded.platforms["macos-arm64-dmg"]?.url).toBe("/download/cairn-macos-arm64.dmg");
    } finally {
      fetchSpy.mockRestore();
    }
  });
});
