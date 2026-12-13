import { LOCALE_LABELS, SUPPORTED_LOCALES, type Locale, type MessageKey } from "../i18n";
import type { Theme } from "../lib/theme";
import { CairnLogoMark, IconGitHub, IconMoon, IconSun } from "./Icons";

export interface HeaderProps {
  readonly locale: Locale;
  readonly onLocaleChange: (locale: Locale) => void;
  readonly theme: Theme;
  readonly onToggleTheme: () => void;
  readonly repoUrl: string;
  readonly t: (key: MessageKey) => string;
}

export function Header({
  locale,
  onLocaleChange,
  theme,
  onToggleTheme,
  repoUrl,
  t,
}: HeaderProps) {
  return (
    <header
      className="sticky top-0 z-30 border-b border-[var(--border-subtle)] backdrop-blur-md"
      style={{ backgroundColor: "var(--bg-canvas-translucent)" }}
    >
      <div className="mx-auto flex h-14 max-w-5xl items-center justify-between gap-3 px-4 sm:px-6">
        <a
          href="#top"
          className="flex shrink-0 items-center gap-2 text-[var(--text-primary)] no-underline"
        >
          <CairnLogoMark size={26} />
          <span className="text-[15px] font-semibold tracking-tight">cairn</span>
        </a>

        <nav
          aria-label={t("a11y.primaryNav")}
          className="hidden items-center gap-1 text-[13px] text-[var(--text-secondary)] md:flex"
        >
          <a
            href="#features"
            className="rounded-md px-3 py-1.5 transition-colors hover:bg-[var(--bg-elevated)] hover:text-[var(--text-primary)]"
          >
            {t("nav.features")}
          </a>
          <a
            href="#databases"
            className="rounded-md px-3 py-1.5 transition-colors hover:bg-[var(--bg-elevated)] hover:text-[var(--text-primary)]"
          >
            {t("nav.databases")}
          </a>
          <a
            href="#security"
            className="rounded-md px-3 py-1.5 transition-colors hover:bg-[var(--bg-elevated)] hover:text-[var(--text-primary)]"
          >
            {t("nav.security")}
          </a>
          <a
            href="#downloads"
            className="rounded-md px-3 py-1.5 transition-colors hover:bg-[var(--bg-elevated)] hover:text-[var(--text-primary)]"
          >
            {t("nav.downloads")}
          </a>
        </nav>

        <div className="flex shrink-0 items-center gap-1.5">
          <label className="sr-only" htmlFor="cairn-lang-select">
            {t("a11y.languageSelect")}
          </label>
          <select
            id="cairn-lang-select"
            aria-label={t("a11y.languageSelect")}
            value={locale}
            onChange={(event) => onLocaleChange(event.target.value as Locale)}
            className="h-8 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 text-xs font-medium text-[var(--text-primary)] transition-colors hover:border-[var(--border-strong)]"
          >
            {SUPPORTED_LOCALES.map((code) => (
              <option key={code} value={code}>
                {LOCALE_LABELS[code]}
              </option>
            ))}
          </select>

          <button
            type="button"
            onClick={onToggleTheme}
            aria-label={theme === "dark" ? t("a11y.switchToLight") : t("a11y.switchToDark")}
            aria-pressed={theme === "dark"}
            data-testid="theme-toggle"
            className="inline-flex h-8 w-8 items-center justify-center rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] text-[var(--text-secondary)] transition-colors hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
          >
            {theme === "dark" ? <IconSun size={15} /> : <IconMoon size={15} />}
          </button>

          <a
            href={repoUrl}
            target="_blank"
            rel="noopener noreferrer"
            aria-label={t("nav.github")}
            className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 text-xs font-medium text-[var(--text-primary)] transition-colors hover:border-[var(--border-strong)] hover:bg-[var(--bg-hover)]"
          >
            <IconGitHub size={14} />
            <span className="hidden sm:inline">{t("nav.github")}</span>
          </a>
        </div>
      </div>
    </header>
  );
}
