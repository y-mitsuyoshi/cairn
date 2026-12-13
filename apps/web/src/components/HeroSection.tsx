import { useState } from "react";
import type { MessageKey } from "../i18n";
import {
  copyToClipboard,
  formatBytes,
  isValidSha256,
  selectPrimaryPlatform,
  type DownloadsManifest,
} from "../lib/downloads";
import { osDisplayName, type DetectedOs } from "../lib/platform";
import { IconCheck, IconCopy, IconDownload } from "./Icons";
import { WorkspacePreview } from "./WorkspacePreview";

export interface HeroSectionProps {
  readonly manifest: DownloadsManifest;
  readonly detectedOs: DetectedOs;
  readonly t: (key: MessageKey, vars?: Readonly<Record<string, string | number>>) => string;
}

interface PlatformStripItem {
  readonly key: string;
  readonly labelKey: MessageKey;
  readonly subKey: MessageKey;
  readonly href: string;
  readonly filename: string;
  readonly sizeText: string | null;
  readonly sha256: string;
  readonly isChecksumFile?: boolean | undefined;
}

export function HeroSection({ manifest, detectedOs, t }: HeroSectionProps) {
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  const primary = selectPrimaryPlatform(manifest, detectedOs);
  const primaryOsName = osDisplayName(primary.os);
  const primarySize = formatBytes(primary.sizeBytes);
  const primaryHasHash = isValidSha256(primary.sha256);

  async function handleCopyHash(key: string, sha256: string) {
    const ok = await copyToClipboard(sha256);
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

  const stripItems: PlatformStripItem[] = platformOrder.map((spec) => {
    const entry = manifest.platforms[spec.key];
    const filename = entry?.filename ?? spec.fallbackFilename;
    return {
      key: spec.key,
      labelKey: spec.labelKey,
      subKey: spec.subKey,
      href: entry?.url ?? `/download/${filename}`,
      filename,
      sizeText: entry ? formatBytes(entry.sizeBytes) : null,
      sha256: entry?.sha256 ?? "",
    };
  });

  stripItems.push({
    key: "checksums",
    labelKey: "hero.platform.checksums",
    subKey: "hero.platform.checksumsSub",
    href: manifest.checksumsUrl || "/SHA256SUMS.txt",
    filename: "SHA256SUMS.txt",
    sizeText: null,
    sha256: "",
    isChecksumFile: true,
  });

  return (
    <section id="top" className="mx-auto max-w-5xl px-4 pb-16 pt-12 sm:px-6 sm:pt-16">
      <div className="max-w-3xl">
        <p className="font-mono text-xs tabular-nums text-[var(--text-secondary)]">
          {t("hero.eyebrow", { version: manifest.version })}
        </p>

        <h1 className="mt-4 text-3xl font-semibold leading-[1.15] tracking-tight text-[var(--text-primary)] sm:text-5xl">
          {t("hero.headline")}
        </h1>

        <p className="mt-4 max-w-2xl text-base leading-relaxed text-[var(--text-secondary)] sm:text-[17px]">
          {t("hero.subtitle")}
        </p>

        {/* Primary OS-detected instant download CTA */}
        <div className="mt-7 flex flex-wrap items-center gap-3">
          <a
            href={primary.url}
            download={primary.filename}
            data-testid="primary-download-cta"
            className="inline-flex items-center gap-2 rounded-md bg-[var(--accent)] px-5 py-2.5 text-sm font-medium text-[var(--accent-fg)] transition-colors hover:bg-[var(--accent-hover)]"
          >
            <IconDownload size={16} />
            <span>
              {t("hero.downloadFor", {
                os: primaryOsName,
                format: primary.format,
              })}
            </span>
          </a>

          <a
            href="#downloads"
            className="inline-flex items-center rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-4 py-2.5 text-sm font-medium text-[var(--text-primary)] transition-colors hover:border-[var(--border-strong)] hover:bg-[var(--bg-hover)]"
          >
            {t("hero.viewAllPlatforms")}
          </a>
        </div>

        {/* Exact version, size, OS requirement, and SHA-256 copy button */}
        <div className="mt-4 flex flex-wrap items-center gap-x-4 gap-y-2 font-mono text-xs tabular-nums text-[var(--text-secondary)]">
          <span>{t("hero.versionLabel", { version: manifest.version })}</span>
          <span aria-hidden="true" className="text-[var(--border-strong)]">
            ·
          </span>
          <span>{primarySize ?? t("hero.sizePending")}</span>
          <span aria-hidden="true" className="text-[var(--border-strong)]">
            ·
          </span>
          <span>{primary.osRequirement}</span>
          <span aria-hidden="true" className="text-[var(--border-strong)]">
            ·
          </span>
          {primaryHasHash ? (
            <button
              type="button"
              onClick={() => void handleCopyHash("primary", primary.sha256)}
              data-testid="primary-copy-sha256"
              className="inline-flex items-center gap-1.5 rounded border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] text-[var(--text-primary)] transition-colors hover:border-[var(--border-strong)]"
            >
              {copiedKey === "primary" ? <IconCheck size={12} /> : <IconCopy size={12} />}
              <span>
                {copiedKey === "primary"
                  ? t("hero.copied")
                  : `${t("hero.copySha256")} (${primary.sha256.slice(0, 10)}…)`}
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

      {/* All Platforms strip */}
      <div
        id="downloads"
        className="mt-9 scroll-mt-20 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)]"
      >
        <div className="flex items-center justify-between border-b border-[var(--border-subtle)] px-4 py-2.5">
          <span className="text-xs font-medium text-[var(--text-secondary)]">
            {t("hero.allPlatformsTitle")}
          </span>
          <span className="font-mono text-xs tabular-nums text-[var(--text-muted)]">
            {manifest.tag}
          </span>
        </div>

        <div className="grid grid-cols-1 divide-y divide-[var(--border-subtle)] sm:grid-cols-2 sm:divide-y-0 lg:grid-cols-3">
          {stripItems.map((item, idx) => {
            const hasHash = !item.isChecksumFile && isValidSha256(item.sha256);
            return (
              <div
                key={item.key}
                className={[
                  "flex items-center justify-between gap-3 px-4 py-3 transition-colors hover:bg-[var(--bg-zebra)]",
                  idx >= 2 ? "sm:border-t sm:border-[var(--border-subtle)]" : "",
                  idx === 2 ? "lg:border-t-0" : "",
                  idx % 2 === 1 ? "sm:border-l sm:border-[var(--border-subtle)] lg:border-l-0" : "",
                  idx % 3 !== 0 ? "lg:border-l lg:border-[var(--border-subtle)]" : "",
                ]
                  .filter(Boolean)
                  .join(" ")}
              >
                <a
                  href={item.href}
                  {...(item.isChecksumFile ? {} : { download: item.filename })}
                  className="min-w-0 flex-1 no-underline"
                >
                  <div className="truncate text-sm font-medium text-[var(--text-primary)]">
                    {t(item.labelKey)}
                  </div>
                  <div className="mt-0.5 truncate font-mono text-[11px] tabular-nums text-[var(--text-muted)]">
                    {t(item.subKey)}
                    {item.sizeText ? ` · ${item.sizeText}` : ""}
                  </div>
                </a>

                {hasHash ? (
                  <button
                    type="button"
                    onClick={() => void handleCopyHash(item.key, item.sha256)}
                    aria-label={`${t("hero.copySha256")} ${item.filename}`}
                    title={t("hero.copySha256")}
                    className="inline-flex h-7 shrink-0 items-center gap-1 rounded border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 font-mono text-[11px] text-[var(--text-secondary)] transition-colors hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
                  >
                    {copiedKey === item.key ? <IconCheck size={12} /> : <IconCopy size={12} />}
                    <span>{copiedKey === item.key ? t("hero.copied") : "SHA"}</span>
                  </button>
                ) : (
                  <a
                    href={item.href}
                    {...(item.isChecksumFile ? {} : { download: item.filename })}
                    aria-label={t(item.labelKey)}
                    className="inline-flex h-7 w-7 shrink-0 items-center justify-center rounded border border-[var(--border-subtle)] bg-[var(--bg-canvas)] text-[var(--text-secondary)] transition-colors hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
                  >
                    <IconDownload size={13} />
                  </a>
                )}
              </div>
            );
          })}
        </div>
      </div>

      {/* Understated static Warm Cairn Studio UI preview */}
      <WorkspacePreview t={t} />
    </section>
  );
}
