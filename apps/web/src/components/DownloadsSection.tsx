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
import type { DetectedOs } from "../lib/platform";
import { IconCheck, IconCopy, IconDownload, IconTerminal } from "./Icons";

export interface DownloadsSectionProps {
  readonly manifest: DownloadsManifest;
  readonly detectedOs: DetectedOs;
  readonly t: (key: MessageKey) => string;
}

interface DownloadRowItem {
  readonly key: string;
  readonly labelKey: MessageKey;
  readonly subKey: MessageKey;
  readonly href: string;
  readonly filename: string;
  readonly sizeText: string | null;
  readonly sha256: string;
  readonly isRecommended: boolean;
  readonly isChecksumFile?: boolean | undefined;
  readonly isExternalStore?: boolean | undefined;
}

const HOMEBREW_COPY_KEY = "macos-homebrew";

export function DownloadsSection({ manifest, detectedOs, t }: DownloadsSectionProps) {
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const primary = selectPrimaryPlatform(manifest, detectedOs);
  const microsoftStoreUrl = getSafeMicrosoftStoreUrl(manifest);

  async function handleCopyValue(key: string, value: string) {
    const ok = await copyToClipboard(value);
    if (ok) {
      setCopiedKey(key);
      window.setTimeout(() => {
        setCopiedKey((current) => (current === key ? null : current));
      }, 2000);
    }
  }

  const platformOrder: readonly {
    readonly key: string;
    readonly labelKey: MessageKey;
    readonly subKey: MessageKey;
    readonly fallbackFilename: string;
  }[] = [
    {
      key: "windows-x64-nsis",
      labelKey: "hero.platform.winExe",
      subKey: "hero.platform.winExeSub",
      fallbackFilename: "cairn-windows-x64-setup.exe",
    },
    {
      key: "windows-x64-msi",
      labelKey: "hero.platform.winMsi",
      subKey: "hero.platform.winMsiSub",
      fallbackFilename: "cairn-windows-x64.msi",
    },
    {
      key: "macos-arm64-dmg",
      labelKey: "hero.platform.macDmg",
      subKey: "hero.platform.macDmgSub",
      fallbackFilename: "cairn-macos-arm64.dmg",
    },
    {
      key: "linux-x64-deb",
      labelKey: "hero.platform.linuxDeb",
      subKey: "hero.platform.linuxDebSub",
      fallbackFilename: "cairn-linux-x64.deb",
    },
    {
      key: "linux-x64-appimage",
      labelKey: "hero.platform.linuxAppImage",
      subKey: "hero.platform.linuxAppImageSub",
      fallbackFilename: "cairn-linux-x64.AppImage",
    },
  ];

  const rows: DownloadRowItem[] = [];

  if (microsoftStoreUrl) {
    rows.push({
      key: "windows-microsoft-store",
      labelKey: "hero.platform.winStore",
      subKey: "hero.platform.winStoreSub",
      href: microsoftStoreUrl,
      filename: "",
      sizeText: null,
      sha256: "",
      isRecommended: detectedOs === "windows",
      isExternalStore: true,
    });
  }

  for (const spec of platformOrder) {
    const entry = manifest.platforms[spec.key];
    const filename = entry?.filename ?? spec.fallbackFilename;
    rows.push({
      key: spec.key,
      labelKey: spec.labelKey,
      subKey: spec.subKey,
      href: entry?.url ?? `/download/${filename}`,
      filename,
      sizeText: entry ? formatBytes(entry.sizeBytes) : null,
      sha256: entry?.sha256 ?? "",
      isRecommended: !microsoftStoreUrl && primary.filename === filename,
    });
  }

  rows.push({
    key: "checksums",
    labelKey: "hero.platform.checksums",
    subKey: "hero.platform.checksumsSub",
    href: manifest.checksumsUrl || "/SHA256SUMS.txt",
    filename: "SHA256SUMS.txt",
    sizeText: null,
    sha256: "",
    isRecommended: false,
    isChecksumFile: true,
  });

  return (
    <section
      id="downloads"
      className="scroll-mt-16 border-t border-[var(--border-subtle)] py-16 sm:py-24"
    >
      <div className="mx-auto max-w-5xl px-4 sm:px-6">
        <div className="flex flex-wrap items-end justify-between gap-4">
          <div className="max-w-xl">
            <h2 className="text-2xl font-semibold tracking-[-0.025em] text-[var(--text-primary)] sm:text-3xl">
              {t("hero.allPlatformsTitle")}
            </h2>
            <p className="mt-2.5 text-sm leading-relaxed text-[var(--text-secondary)] sm:text-[15px]">
              {t("hero.downloadsSubtitle")}
            </p>
          </div>
          <span className="rounded-full border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-1 font-mono text-xs tabular-nums text-[var(--text-secondary)]">
            {manifest.tag}
          </span>
        </div>

        <div className="mt-8 overflow-hidden rounded-2xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] divide-y divide-[var(--border-subtle)]">
          {rows.map((item) => {
            const hasHash = !item.isChecksumFile && isValidSha256(item.sha256);
            return (
              <div
                key={item.key}
                className="flex flex-col gap-3 px-4 py-3.5 transition-colors hover:bg-[var(--bg-zebra)] sm:flex-row sm:items-center sm:justify-between sm:px-5"
              >
                <div className="min-w-0">
                  <div className="flex flex-wrap items-center gap-2">
                    <a
                      href={item.href}
                      {...(item.isExternalStore
                        ? { target: "_blank", rel: "noopener noreferrer" }
                        : item.isChecksumFile
                          ? {}
                          : { download: item.filename })}
                      className="text-sm font-medium text-[var(--text-primary)] hover:text-[var(--accent)]"
                    >
                      {t(item.labelKey)}
                    </a>
                    {item.isRecommended ? (
                      <span className="rounded-md bg-[var(--accent-soft)] px-2 py-0.5 font-mono text-[10px] font-medium text-[var(--accent)]">
                        {t("hero.recommended")}
                      </span>
                    ) : null}
                  </div>
                  <div className="mt-0.5 font-mono text-xs tabular-nums text-[var(--text-muted)]">
                    {t(item.subKey)}
                    {item.sizeText ? ` · ${item.sizeText}` : ""}
                  </div>
                </div>

                <div className="flex shrink-0 items-center gap-2">
                  {hasHash ? (
                    <button
                      type="button"
                      onClick={() => void handleCopyValue(item.key, item.sha256)}
                      aria-label={`${t("hero.copySha256")} ${item.filename}`}
                      className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2.5 font-mono text-[11px] text-[var(--text-secondary)] transition-colors hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
                    >
                      {copiedKey === item.key ? <IconCheck size={12} /> : <IconCopy size={12} />}
                      <span>{copiedKey === item.key ? t("hero.copied") : "SHA-256"}</span>
                    </button>
                  ) : null}

                  <a
                    href={item.href}
                    {...(item.isExternalStore
                      ? { target: "_blank", rel: "noopener noreferrer" }
                      : item.isChecksumFile
                        ? {}
                        : { download: item.filename })}
                    aria-label={t(item.labelKey)}
                    className={
                      item.isRecommended
                        ? "inline-flex h-8 items-center gap-1.5 rounded-lg bg-[var(--accent)] px-3 text-xs font-medium text-[var(--accent-fg)] transition-colors hover:bg-[var(--accent-hover)]"
                        : "inline-flex h-8 items-center gap-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-3 text-xs font-medium text-[var(--text-primary)] transition-colors hover:border-[var(--border-strong)] hover:bg-[var(--bg-hover)]"
                    }
                  >
                    <IconDownload size={13} />
                    <span>
                      {item.isExternalStore
                        ? t("hero.platform.winStoreAction")
                        : item.isChecksumFile
                          ? "SHA256SUMS.txt"
                          : item.filename}
                    </span>
                  </a>
                </div>
              </div>
            );
          })}
        </div>

        {/* macOS Homebrew 1-click install bar (visible to all visitors) */}
        <div className="mt-4 rounded-2xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-4 py-3.5 sm:px-5">
          <div className="flex flex-col gap-3 sm:flex-row sm:items-end sm:justify-between">
            <div className="min-w-0 flex-1">
              <div className="flex flex-wrap items-center gap-2 text-sm font-medium text-[var(--text-primary)]">
                <IconTerminal size={14} className="shrink-0 text-[var(--accent)]" />
                <span>{t("hero.homebrew.label")}</span>
                <span className="font-mono text-xs font-normal text-[var(--text-muted)]">
                  macOS
                </span>
              </div>
              <pre className="m-0 mt-2 overflow-x-auto whitespace-nowrap rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-3 py-1.5 font-mono text-xs text-[var(--text-primary)]">
                <code>{HOMEBREW_INSTALL_CMD}</code>
              </pre>
            </div>

            <button
              type="button"
              onClick={() => void handleCopyValue(HOMEBREW_COPY_KEY, HOMEBREW_INSTALL_CMD)}
              data-testid="downloads-homebrew-copy"
              aria-label={`${t("hero.homebrew.copy")} ${HOMEBREW_INSTALL_CMD}`}
              className="inline-flex h-8 shrink-0 items-center justify-center gap-1.5 self-start rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-3 text-xs font-medium text-[var(--text-primary)] transition-colors hover:border-[var(--border-strong)] hover:bg-[var(--bg-hover)] sm:self-end"
            >
              {copiedKey === HOMEBREW_COPY_KEY ? <IconCheck size={12} /> : <IconCopy size={12} />}
              <span>
                {copiedKey === HOMEBREW_COPY_KEY
                  ? t("hero.homebrew.copied")
                  : t("hero.homebrew.copy")}
              </span>
            </button>
          </div>
          <p className="mt-2.5 text-xs leading-relaxed text-[var(--text-muted)]">
            {t("hero.homebrew.macUnsignedTip")}
          </p>
        </div>
      </div>
    </section>
  );
}
