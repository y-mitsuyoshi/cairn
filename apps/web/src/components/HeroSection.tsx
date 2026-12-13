import { useState } from "react";
import type { MessageKey } from "../i18n";
import {
  HOMEBREW_INSTALL_CMD,
  copyToClipboard,
  formatBytes,
  getSafeMicrosoftStoreUrl,
  isValidSha256,
  selectPrimaryPlatform,
  type DownloadsManifest,
} from "../lib/downloads";
import { osDisplayName, type DetectedOs } from "../lib/platform";
import { IconCheck, IconCopy, IconDownload, IconTerminal } from "./Icons";
import { WorkspacePreview } from "./WorkspacePreview";

export interface HeroSectionProps {
  readonly manifest: DownloadsManifest;
  readonly detectedOs: DetectedOs;
  readonly t: (key: MessageKey, vars?: Readonly<Record<string, string | number>>) => string;
}

export function HeroSection({ manifest, detectedOs, t }: HeroSectionProps) {
  const [copiedPrimary, setCopiedPrimary] = useState(false);
  const [copiedHomebrew, setCopiedHomebrew] = useState(false);

  const primary = selectPrimaryPlatform(manifest, detectedOs);
  const primaryOsName = osDisplayName(primary.os);
  const primarySize = formatBytes(primary.sizeBytes);
  const primaryHasHash = isValidSha256(primary.sha256);
  const microsoftStoreUrl = getSafeMicrosoftStoreUrl(manifest);
  const showStorePrimary = detectedOs === "windows" && microsoftStoreUrl !== null;
  const showMacHomebrew = detectedOs === "macos";

  async function handleCopyPrimaryHash() {
    const ok = await copyToClipboard(primary.sha256);
    if (ok) {
      setCopiedPrimary(true);
      window.setTimeout(() => setCopiedPrimary(false), 2000);
    }
  }

  async function handleCopyHomebrew() {
    const ok = await copyToClipboard(HOMEBREW_INSTALL_CMD);
    if (ok) {
      setCopiedHomebrew(true);
      window.setTimeout(() => setCopiedHomebrew(false), 2000);
    }
  }

  return (
    <section id="top" className="mx-auto max-w-5xl px-4 pb-16 pt-14 sm:px-6 sm:pb-24 sm:pt-20">
      <div className="mx-auto max-w-3xl text-center">
        <div className="inline-flex items-center gap-2 rounded-full border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-1 font-mono text-[11px] tabular-nums text-[var(--text-secondary)]">
          <span
            className="h-1.5 w-1.5 rounded-full"
            style={{ backgroundColor: "var(--accent)" }}
            aria-hidden="true"
          />
          <span>{t("hero.eyebrow", { version: manifest.version })}</span>
        </div>

        <h1 className="mt-6 text-balance text-3xl font-semibold leading-[1.12] tracking-[-0.03em] text-[var(--text-primary)] sm:text-5xl">
          {t("hero.headline")}
        </h1>

        <p className="mx-auto mt-5 max-w-2xl text-base leading-relaxed text-[var(--text-secondary)] sm:text-[17px]">
          {t("hero.subtitle")}
        </p>

        {/* Clean Primary CTA + Quiet Secondary Link */}
        <div className="mt-8 flex flex-wrap items-center justify-center gap-3">
          {showStorePrimary ? (
            <>
              <a
                href={microsoftStoreUrl}
                target="_blank"
                rel="noopener noreferrer"
                data-testid="primary-store-cta"
                className="inline-flex items-center gap-2 rounded-xl bg-[var(--accent)] px-6 py-3 text-sm font-medium text-[var(--accent-fg)] transition-all hover:bg-[var(--accent-hover)]"
                style={{ boxShadow: "var(--shadow-cta)" }}
              >
                <IconDownload size={16} />
                <span>{t("hero.getFromMicrosoftStore")}</span>
              </a>

              <a
                href={primary.url}
                download={primary.filename}
                data-testid="primary-download-cta"
                className="inline-flex items-center gap-2 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-5 py-3 text-sm font-medium text-[var(--text-primary)] transition-colors hover:border-[var(--border-strong)] hover:bg-[var(--bg-hover)]"
              >
                <IconDownload size={15} />
                <span>{t("hero.directDownloadExe")}</span>
              </a>
            </>
          ) : (
            <a
              href={primary.url}
              download={primary.filename}
              data-testid="primary-download-cta"
              className="inline-flex items-center gap-2 rounded-xl bg-[var(--accent)] px-6 py-3 text-sm font-medium text-[var(--accent-fg)] transition-all hover:bg-[var(--accent-hover)]"
              style={{ boxShadow: "var(--shadow-cta)" }}
            >
              <IconDownload size={16} />
              <span>
                {t("hero.downloadFor", {
                  os: primaryOsName,
                  format: primary.format,
                })}
              </span>
            </a>
          )}

          <a
            href="#downloads"
            className="inline-flex items-center rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-5 py-3 text-sm font-medium text-[var(--text-primary)] transition-colors hover:border-[var(--border-strong)] hover:bg-[var(--bg-hover)]"
          >
            {t("hero.viewAllPlatforms")}
          </a>
        </div>

        {/* macOS Homebrew 1-click install pill */}
        {showMacHomebrew ? (
          <div className="mx-auto mt-5 max-w-2xl text-left">
            <div className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3.5 py-2.5">
              <div className="flex items-center justify-between gap-2">
                <span className="inline-flex items-center gap-1.5 text-[11px] font-medium text-[var(--text-secondary)]">
                  <IconTerminal size={13} className="shrink-0 text-[var(--accent)]" />
                  <span>{t("hero.homebrew.label")}</span>
                </span>
                <button
                  type="button"
                  onClick={() => void handleCopyHomebrew()}
                  data-testid="hero-homebrew-copy"
                  aria-label={`${t("hero.homebrew.copy")} ${HOMEBREW_INSTALL_CMD}`}
                  className="inline-flex shrink-0 items-center gap-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2.5 py-1 text-[11px] font-medium text-[var(--text-primary)] transition-colors hover:border-[var(--border-strong)] hover:bg-[var(--bg-hover)]"
                >
                  {copiedHomebrew ? <IconCheck size={12} /> : <IconCopy size={12} />}
                  <span>
                    {copiedHomebrew ? t("hero.homebrew.copied") : t("hero.homebrew.copy")}
                  </span>
                </button>
              </div>
              <pre className="m-0 mt-2 overflow-x-auto whitespace-nowrap rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-3 py-1.5 font-mono text-xs text-[var(--text-primary)]">
                <code>{HOMEBREW_INSTALL_CMD}</code>
              </pre>
            </div>
            <p className="mt-2 text-center text-xs leading-relaxed text-[var(--text-muted)]">
              {t("hero.homebrew.macUnsignedTip")}
            </p>
          </div>
        ) : null}

        {/* Minimal 1-line release meta + SHA-256 copy */}
        <div className="mt-5 flex flex-wrap items-center justify-center gap-x-3 gap-y-2 font-mono text-xs tabular-nums text-[var(--text-muted)]">
          <span>{t("hero.versionLabel", { version: manifest.version })}</span>
          <span aria-hidden="true">·</span>
          <span>{primarySize ?? t("hero.sizePending")}</span>
          <span aria-hidden="true">·</span>
          <span>{primary.osRequirement}</span>
          <span aria-hidden="true">·</span>
          {primaryHasHash ? (
            <button
              type="button"
              onClick={() => void handleCopyPrimaryHash()}
              data-testid="primary-copy-sha256"
              className="inline-flex items-center gap-1.5 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] text-[var(--text-secondary)] transition-colors hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
            >
              {copiedPrimary ? <IconCheck size={12} /> : <IconCopy size={12} />}
              <span>
                {copiedPrimary
                  ? t("hero.copied")
                  : `${t("hero.copySha256")} (${primary.sha256.slice(0, 8)}…)`}
              </span>
            </button>
          ) : (
            <a
              href={manifest.checksumsUrl || "/SHA256SUMS.txt"}
              className="underline decoration-[var(--border-strong)] underline-offset-4 transition-colors hover:text-[var(--text-primary)]"
            >
              {t("hero.checksumsLink")}
            </a>
          )}
        </div>
      </div>

      {/* Product-first interactive desktop showcase */}
      <WorkspacePreview t={t} />
    </section>
  );
}
