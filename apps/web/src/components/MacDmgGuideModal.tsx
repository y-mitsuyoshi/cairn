import { useEffect, useState } from "react";
import type { MessageKey } from "../i18n";
import { MACOS_XATTR_CMD, copyToClipboard } from "../lib/downloads";
import { IconCheck, IconCopy, IconTerminal } from "./Icons";

export interface MacDmgGuideModalProps {
  readonly open: boolean;
  readonly onClose: () => void;
  readonly t: (key: MessageKey) => string;
}

export function MacDmgGuideModal({ open, onClose, t }: MacDmgGuideModalProps) {
  const [copiedXattr, setCopiedXattr] = useState(false);

  useEffect(() => {
    if (!open) return;
    function handleKeyDown(event: KeyboardEvent) {
      if (event.key === "Escape") {
        onClose();
      }
    }
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [open, onClose]);

  if (!open) return null;

  async function handleCopyXattr() {
    const ok = await copyToClipboard(MACOS_XATTR_CMD);
    if (ok) {
      setCopiedXattr(true);
      window.setTimeout(() => setCopiedXattr(false), 2000);
    }
  }

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby="mac-dmg-guide-title"
      data-testid="mac-dmg-guide-modal"
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-4 backdrop-blur-xs"
      onClick={(event) => {
        if (event.target === event.currentTarget) {
          onClose();
        }
      }}
    >
      <div className="w-full max-w-lg rounded-2xl border border-[var(--border-strong)] bg-[var(--bg-surface)] p-5 text-left shadow-2xl sm:p-6">
        <div className="flex items-start justify-between gap-4">
          <div>
            <h3
              id="mac-dmg-guide-title"
              className="text-base font-semibold tracking-[-0.015em] text-[var(--text-primary)] sm:text-lg"
            >
              {t("dmgGuide.title")}
            </h3>
            <p className="mt-1.5 text-xs leading-relaxed text-[var(--text-secondary)]">
              {t("dmgGuide.subtitle")}
            </p>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label={t("dmgGuide.close")}
            className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2.5 py-1 text-xs font-medium text-[var(--text-secondary)] transition-colors hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
          >
            ✕
          </button>
        </div>

        <div className="mt-4 space-y-3">
          <div className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-3.5">
            <div className="text-xs font-semibold text-[var(--text-primary)]">
              {t("dmgGuide.step1Title")}
            </div>
            <p className="mt-1 text-xs leading-relaxed text-[var(--text-secondary)]">
              {t("dmgGuide.step1Body")}
            </p>
          </div>

          <div className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-3.5">
            <div className="text-xs font-semibold text-[var(--text-primary)]">
              {t("dmgGuide.step2Title")}
            </div>

            <div className="mt-2.5 space-y-3">
              <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-3">
                <div className="text-[11px] font-medium text-[var(--text-primary)]">
                  {t("dmgGuide.optionGuiLabel")}
                </div>
                <p className="mt-1 text-xs leading-relaxed text-[var(--text-secondary)]">
                  {t("dmgGuide.optionGuiBody")}
                </p>
              </div>

              <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-3">
                <div className="flex items-center justify-between gap-2">
                  <span className="inline-flex items-center gap-1.5 text-[11px] font-medium text-[var(--text-primary)]">
                    <IconTerminal size={12} className="text-[var(--accent)]" />
                    <span>{t("dmgGuide.optionCliLabel")}</span>
                  </span>
                  <button
                    type="button"
                    onClick={() => void handleCopyXattr()}
                    data-testid="dmg-guide-copy-xattr"
                    aria-label={`${t("hero.homebrew.copy")} ${MACOS_XATTR_CMD}`}
                    className="inline-flex shrink-0 items-center gap-1 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-1 text-[11px] font-medium text-[var(--text-primary)] transition-colors hover:border-[var(--border-strong)] hover:bg-[var(--bg-hover)]"
                  >
                    {copiedXattr ? <IconCheck size={11} /> : <IconCopy size={11} />}
                    <span>{copiedXattr ? t("hero.copied") : t("hero.homebrew.copy")}</span>
                  </button>
                </div>
                <pre className="m-0 mt-2 overflow-x-auto whitespace-nowrap rounded-md border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono text-[11px] text-[var(--text-primary)]">
                  <code>{MACOS_XATTR_CMD}</code>
                </pre>
              </div>
            </div>
          </div>
        </div>

        <div className="mt-4 flex flex-wrap items-center justify-between gap-3 pt-1">
          <p className="m-0 max-w-sm text-[11px] leading-relaxed text-[var(--text-muted)]">
            {t("dmgGuide.footerNote")}
          </p>
          <button
            type="button"
            onClick={onClose}
            data-testid="dmg-guide-close"
            className="inline-flex items-center rounded-xl bg-[var(--accent)] px-4 py-2 text-xs font-medium text-[var(--accent-fg)] transition-colors hover:bg-[var(--accent-hover)]"
          >
            {t("dmgGuide.close")}
          </button>
        </div>
      </div>
    </div>
  );
}
