import { useState } from "react";
import type { MessageKey } from "../i18n";
import {
  HOMEBREW_INSTALL_CMD,
  MACOS_CURL_INSTALL_CMD,
  copyToClipboard,
} from "../lib/downloads";
import { IconCheck, IconCopy, IconTerminal } from "./Icons";

export type MacInstallMethod = "homebrew" | "curl";

export interface MacInstallCardProps {
  readonly variant: "hero" | "downloads";
  readonly t: (key: MessageKey) => string;
  readonly onOpenDmgGuide?: (() => void) | undefined;
}

export function MacInstallCard({ variant, t, onOpenDmgGuide }: MacInstallCardProps) {
  const [method, setMethod] = useState<MacInstallMethod>("homebrew");
  const [copiedMethod, setCopiedMethod] = useState<MacInstallMethod | null>(null);

  const isHero = variant === "hero";
  const command = method === "homebrew" ? HOMEBREW_INSTALL_CMD : MACOS_CURL_INSTALL_CMD;
  const isCopied = copiedMethod === method;
  const copyTestId = isHero ? "hero-homebrew-copy" : "downloads-homebrew-copy";
  const homebrewTabTestId = isHero ? "hero-macos-tab-homebrew" : "downloads-macos-tab-homebrew";
  const curlTabTestId = isHero ? "hero-macos-tab-curl" : "downloads-macos-tab-curl";

  async function handleCopy() {
    const targetMethod = method;
    const ok = await copyToClipboard(command);
    if (ok) {
      setCopiedMethod(targetMethod);
      window.setTimeout(() => {
        setCopiedMethod((current) => (current === targetMethod ? null : current));
      }, 2000);
    }
  }

  return (
    <div
      className={
        isHero
          ? "mx-auto mt-8 max-w-2xl rounded-2xl border border-[var(--border-strong)] bg-[var(--bg-surface)] p-4 text-left sm:p-5"
          : "mt-4 rounded-2xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-4 py-3.5 sm:px-5"
      }
      style={isHero ? { boxShadow: "var(--shadow-card)" } : undefined}
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-2">
          <span className="inline-flex items-center gap-1.5 text-xs font-medium text-[var(--text-primary)]">
            <IconTerminal size={14} className="shrink-0 text-[var(--accent)]" />
            <span>{t("hero.homebrew.label")}</span>
          </span>
          <div
            role="tablist"
            aria-label="macOS install method"
            className="inline-flex items-center rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-0.5"
          >
            <button
              type="button"
              role="tab"
              aria-selected={method === "homebrew"}
              data-testid={homebrewTabTestId}
              onClick={() => setMethod("homebrew")}
              className={
                method === "homebrew"
                  ? "inline-flex items-center gap-1.5 rounded-md bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] font-medium text-[var(--text-primary)] shadow-xs"
                  : "inline-flex items-center gap-1.5 rounded-md px-2.5 py-1 text-[11px] font-medium text-[var(--text-muted)] transition-colors hover:text-[var(--text-primary)]"
              }
            >
              <span>{t("hero.macosInstall.tabHomebrew")}</span>
              <span className="rounded bg-[var(--accent-soft)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--accent)]">
                {t("hero.macosInstall.recommendedBadge")}
              </span>
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={method === "curl"}
              data-testid={curlTabTestId}
              onClick={() => setMethod("curl")}
              className={
                method === "curl"
                  ? "inline-flex items-center gap-1.5 rounded-md bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] font-medium text-[var(--text-primary)] shadow-xs"
                  : "inline-flex items-center gap-1.5 rounded-md px-2.5 py-1 text-[11px] font-medium text-[var(--text-muted)] transition-colors hover:text-[var(--text-primary)]"
              }
            >
              <span>{t("hero.macosInstall.tabCurl")}</span>
            </button>
          </div>
        </div>

        <button
          type="button"
          onClick={() => void handleCopy()}
          data-testid={copyTestId}
          aria-label={`${t("hero.homebrew.copy")} ${command}`}
          className={
            isHero
              ? "inline-flex shrink-0 items-center gap-1.5 rounded-lg bg-[var(--accent)] px-3.5 py-1.5 text-xs font-medium text-[var(--accent-fg)] transition-colors hover:bg-[var(--accent-hover)]"
              : "inline-flex h-8 shrink-0 items-center gap-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-3 text-xs font-medium text-[var(--text-primary)] transition-colors hover:border-[var(--border-strong)] hover:bg-[var(--bg-hover)]"
          }
          style={isHero ? { boxShadow: "var(--shadow-cta)" } : undefined}
        >
          {isCopied ? <IconCheck size={13} /> : <IconCopy size={13} />}
          <span>{isCopied ? t("hero.homebrew.copied") : t("hero.homebrew.copy")}</span>
        </button>
      </div>

      <pre className="m-0 mt-3 overflow-x-auto whitespace-nowrap rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-3.5 py-2.5 font-mono text-xs text-[var(--text-primary)] sm:text-[13px]">
        <code>{command}</code>
      </pre>

      <div className="mt-2.5 flex flex-wrap items-center justify-between gap-2 text-xs leading-relaxed text-[var(--text-muted)]">
        <p className="m-0">
          {method === "homebrew"
            ? t("hero.macosInstall.homebrewNote")
            : t("hero.macosInstall.curlNote")}
        </p>

        <div className="flex shrink-0 items-center gap-3">
          {method === "curl" ? (
            <a
              href="/install.sh"
              target="_blank"
              rel="noopener noreferrer"
              data-testid={isHero ? "hero-inspect-install-script" : "downloads-inspect-install-script"}
              className="font-mono text-[11px] text-[var(--accent)] underline decoration-[var(--accent)]/40 underline-offset-4 transition-colors hover:text-[var(--accent-hover)]"
            >
              {t("hero.macosInstall.inspectScript")}
            </a>
          ) : null}

          {onOpenDmgGuide ? (
            <button
              type="button"
              onClick={onOpenDmgGuide}
              className="text-[11px] text-[var(--text-secondary)] underline decoration-[var(--border-strong)] underline-offset-4 transition-colors hover:text-[var(--text-primary)]"
            >
              {t("hero.macosInstall.firstLaunchLink")}
            </button>
          ) : null}
        </div>
      </div>
    </div>
  );
}
