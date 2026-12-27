import { useCallback, useEffect, useMemo, useState } from "react";
import { DatabasesSection } from "./components/DatabasesSection";
import { DownloadsSection } from "./components/DownloadsSection";
import { FeaturesSection } from "./components/FeaturesSection";
import { Footer } from "./components/Footer";
import { Header } from "./components/Header";
import { HeroSection } from "./components/HeroSection";
import { MacDmgGuideModal } from "./components/MacDmgGuideModal";
import { SecuritySection } from "./components/SecuritySection";
import {
  applyLocaleToDocument,
  resolveInitialLocale,
  translate,
  type Locale,
  type MessageKey,
} from "./i18n";
import {
  FALLBACK_MANIFEST,
  fetchDownloadsManifest,
  getSafeChecksumsHref,
  getSafeExternalHttpsUrl,
  sanitizeRepositorySlug,
  type DownloadsManifest,
} from "./lib/downloads";
import { detectUserOs, type DetectedOs } from "./lib/platform";
import { applyThemeToDocument, resolveInitialTheme, type Theme } from "./lib/theme";

export interface AppProps {
  readonly initialLocale?: Locale | undefined;
  readonly initialTheme?: Theme | undefined;
  readonly initialOs?: DetectedOs | undefined;
  readonly initialManifest?: DownloadsManifest | undefined;
  readonly skipManifestFetch?: boolean | undefined;
}

export function App({
  initialLocale,
  initialTheme,
  initialOs,
  initialManifest,
  skipManifestFetch = false,
}: AppProps) {
  const [locale, setLocale] = useState<Locale>(() => initialLocale ?? resolveInitialLocale());
  const [theme, setTheme] = useState<Theme>(() => initialTheme ?? resolveInitialTheme());
  const [manifest, setManifest] = useState<DownloadsManifest>(
    () => initialManifest ?? FALLBACK_MANIFEST,
  );
  const [macDmgGuideOpen, setMacDmgGuideOpen] = useState(false);
  const detectedOs = useMemo<DetectedOs>(() => initialOs ?? detectUserOs(), [initialOs]);

  useEffect(() => {
    applyLocaleToDocument(locale);
  }, [locale]);

  useEffect(() => {
    applyThemeToDocument(theme, false);
  }, [theme]);

  useEffect(() => {
    if (skipManifestFetch) return;
    const controller = new AbortController();
    let active = true;
    void fetchDownloadsManifest(controller.signal).then((loaded) => {
      if (active) {
        setManifest(loaded);
      }
    });
    return () => {
      active = false;
      controller.abort();
    };
  }, [skipManifestFetch]);

  const t = useCallback(
    (key: MessageKey, vars?: Readonly<Record<string, string | number>>) =>
      translate(locale, key, vars),
    [locale],
  );

  const handleLocaleChange = useCallback((next: Locale) => {
    setLocale(next);
  }, []);

  const handleToggleTheme = useCallback(() => {
    setTheme((prev) => {
      const next: Theme = prev === "dark" ? "light" : "dark";
      applyThemeToDocument(next, true);
      return next;
    });
  }, []);

  const safeRepo = sanitizeRepositorySlug(manifest.repository);
  const repoUrl = `https://github.com/${safeRepo}`;
  const releaseNotesUrl = getSafeExternalHttpsUrl(manifest.releaseNotesUrl, `${repoUrl}/releases`);
  const checksumsUrl = getSafeChecksumsHref(manifest.checksumsUrl);

  return (
    <div className="min-h-screen bg-[var(--bg-canvas)] text-[var(--text-primary)]">
      <a
        href="#main-content"
        className="sr-only focus:not-sr-only focus:fixed focus:left-4 focus:top-4 focus:z-50 focus:rounded-md focus:bg-[var(--accent)] focus:px-3 focus:py-2 focus:text-xs focus:font-medium focus:text-[var(--accent-fg)]"
      >
        {t("a11y.skipToContent")}
      </a>

      <Header
        locale={locale}
        onLocaleChange={handleLocaleChange}
        theme={theme}
        onToggleTheme={handleToggleTheme}
        repoUrl={repoUrl}
        t={t}
      />

      <main id="main-content">
        <HeroSection
          manifest={manifest}
          detectedOs={detectedOs}
          t={t}
          onOpenMacDmgGuide={() => setMacDmgGuideOpen(true)}
        />
        <FeaturesSection t={t} />
        <DatabasesSection t={t} />
        <SecuritySection detectedOs={detectedOs} checksumsUrl={checksumsUrl} t={t} />
        <DownloadsSection
          manifest={manifest}
          detectedOs={detectedOs}
          t={t}
          onOpenMacDmgGuide={() => setMacDmgGuideOpen(true)}
        />
      </main>

      <Footer
        repoUrl={repoUrl}
        releaseNotesUrl={releaseNotesUrl}
        checksumsUrl={checksumsUrl}
        t={t}
      />

      <MacDmgGuideModal
        open={macDmgGuideOpen}
        onClose={() => setMacDmgGuideOpen(false)}
        t={t}
      />
    </div>
  );
}

export default App;
