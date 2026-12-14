import type { MessageKey } from "../i18n";
import { CairnLogoMark } from "./Icons";

export interface FooterProps {
  readonly repoUrl: string;
  readonly releaseNotesUrl: string;
  readonly checksumsUrl: string;
  readonly t: (key: MessageKey) => string;
}

export function Footer({ repoUrl, releaseNotesUrl, checksumsUrl, t }: FooterProps) {
  return (
    <footer className="border-t border-[var(--border-subtle)] bg-[var(--bg-canvas)] py-8">
      <div className="mx-auto flex max-w-5xl flex-col items-start justify-between gap-4 px-4 text-xs text-[var(--text-secondary)] sm:flex-row sm:items-center sm:px-6">
        <div className="flex items-center gap-2 text-[var(--text-primary)]">
          <CairnLogoMark size={20} />
          <span className="font-semibold">cairn</span>
          <span aria-hidden="true" className="text-[var(--border-strong)]">
            ·
          </span>
          <span className="text-[var(--text-secondary)]">{t("footer.license")}</span>
        </div>

        <div className="flex flex-wrap items-center gap-x-5 gap-y-2">
          <a
            href={repoUrl}
            target="_blank"
            rel="noopener noreferrer"
            className="transition-colors hover:text-[var(--text-primary)]"
          >
            {t("footer.github")}
          </a>
          <a
            href={releaseNotesUrl}
            target="_blank"
            rel="noopener noreferrer"
            className="transition-colors hover:text-[var(--text-primary)]"
          >
            {t("footer.releaseNotes")}
          </a>
          <a
            href={`${repoUrl}/blob/main/CODE_SIGNING_POLICY.md`}
            target="_blank"
            rel="noopener noreferrer"
            className="transition-colors hover:text-[var(--text-primary)]"
          >
            {t("footer.codeSigningPolicy")}
          </a>
          <a
            href={`${repoUrl}/blob/main/PRIVACY.md`}
            target="_blank"
            rel="noopener noreferrer"
            className="transition-colors hover:text-[var(--text-primary)]"
          >
            {t("footer.privacyPolicy")}
          </a>
          <a
            href={`${repoUrl}/blob/main/TRADEMARKS.md`}
            target="_blank"
            rel="noopener noreferrer"
            className="transition-colors hover:text-[var(--text-primary)]"
          >
            {t("footer.trademarks")}
          </a>
          <a
            href={checksumsUrl}
            className="font-mono transition-colors hover:text-[var(--text-primary)]"
          >
            {t("footer.checksums")}
          </a>
        </div>
      </div>

      <div className="mx-auto mt-5 max-w-5xl border-t border-[var(--border-subtle)]/60 px-4 pt-4 text-[11px] leading-relaxed text-[var(--text-muted)] sm:px-6">
        <p data-testid="footer-trademark-notice">
          {t("footer.trademarkNotice")}{" "}
          <a
            href={`${repoUrl}/blob/main/TRADEMARKS.md`}
            target="_blank"
            rel="noopener noreferrer"
            className="underline decoration-[var(--border-strong)] underline-offset-2 transition-colors hover:text-[var(--text-secondary)]"
          >
            TRADEMARKS.md
          </a>
        </p>
      </div>
    </footer>
  );
}
