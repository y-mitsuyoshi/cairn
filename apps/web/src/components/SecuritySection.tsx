import { useState } from "react";
import type { MessageKey } from "../i18n";
import { copyToClipboard } from "../lib/downloads";
import type { DetectedOs } from "../lib/platform";
import { IconCheck, IconCopy, IconShield } from "./Icons";

export interface SecuritySectionProps {
  readonly detectedOs: DetectedOs;
  readonly checksumsUrl: string;
  readonly t: (key: MessageKey) => string;
}

const VERIFY_COMMANDS: Readonly<Record<DetectedOs, string>> = {
  windows: "(Get-FileHash -Algorithm SHA256 .\\cairn-windows-x64-setup.exe).Hash.ToLowerInvariant()",
  macos: "shasum -a 256 cairn-macos-arm64.dmg",
  linux: "sha256sum -c SHA256SUMS.txt --ignore-missing",
};

const SECURITY_ITEMS: readonly {
  readonly id: string;
  readonly titleKey: MessageKey;
  readonly bodyKey: MessageKey;
}[] = [
  {
    id: "rustls",
    titleKey: "security.item.rustls.title",
    bodyKey: "security.item.rustls.body",
  },
  {
    id: "keychain",
    titleKey: "security.item.keychain.title",
    bodyKey: "security.item.keychain.body",
  },
  {
    id: "guardrails",
    titleKey: "security.item.guardrails.title",
    bodyKey: "security.item.guardrails.body",
  },
  {
    id: "offline",
    titleKey: "security.item.offline.title",
    bodyKey: "security.item.offline.body",
  },
];

export function SecuritySection({ detectedOs, checksumsUrl, t }: SecuritySectionProps) {
  const [selectedOs, setSelectedOs] = useState<DetectedOs>(detectedOs);
  const [copiedCmd, setCopiedCmd] = useState(false);

  const command = VERIFY_COMMANDS[selectedOs];

  async function handleCopyCommand() {
    const ok = await copyToClipboard(command);
    if (ok) {
      setCopiedCmd(true);
      window.setTimeout(() => setCopiedCmd(false), 2000);
    }
  }

  const tabs: readonly { readonly os: DetectedOs; readonly labelKey: MessageKey }[] = [
    { os: "windows", labelKey: "security.verify.tabWindows" },
    { os: "macos", labelKey: "security.verify.tabMacos" },
    { os: "linux", labelKey: "security.verify.tabLinux" },
  ];

  return (
    <section
      id="security"
      className="scroll-mt-16 border-t border-[var(--border-subtle)] py-16 sm:py-20"
    >
      <div className="mx-auto max-w-5xl px-4 sm:px-6">
        <div className="max-w-2xl">
          <p className="font-mono text-xs uppercase tracking-wider text-[var(--text-muted)]">
            {t("security.eyebrow")}
          </p>
          <h2 className="mt-2 text-2xl font-semibold tracking-tight text-[var(--text-primary)] sm:text-3xl">
            {t("security.title")}
          </h2>
          <p className="mt-3 text-sm leading-relaxed text-[var(--text-secondary)] sm:text-base">
            {t("security.subtitle")}
          </p>
        </div>

        {/* 4-point factual security checklist */}
        <div className="mt-10 grid grid-cols-1 gap-4 md:grid-cols-2">
          {SECURITY_ITEMS.map((item) => (
            <div
              key={item.id}
              className="flex items-start gap-3.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-5"
            >
              <div className="mt-0.5 text-[var(--accent)]">
                <IconShield size={17} />
              </div>
              <div>
                <h3 className="text-[15px] font-semibold tracking-tight text-[var(--text-primary)]">
                  {t(item.titleKey)}
                </h3>
                <p className="mt-1.5 text-sm leading-relaxed text-[var(--text-secondary)]">
                  {t(item.bodyKey)}
                </p>
              </div>
            </div>
          ))}
        </div>

        {/* SHA-256 verification commands per OS */}
        <div className="mt-8 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-5">
          <div className="flex flex-wrap items-baseline justify-between gap-2">
            <div>
              <h3 className="text-[15px] font-semibold tracking-tight text-[var(--text-primary)]">
                {t("security.verify.title")}
              </h3>
              <p className="mt-1 text-sm text-[var(--text-secondary)]">
                {t("security.verify.subtitle")}
              </p>
            </div>
            <a
              href={checksumsUrl}
              className="font-mono text-xs text-[var(--accent)] underline decoration-[var(--border-strong)] underline-offset-4 hover:text-[var(--accent-hover)]"
            >
              SHA256SUMS.txt
            </a>
          </div>

          <div
            role="tablist"
            aria-label={t("security.verify.title")}
            className="mt-4 flex flex-wrap gap-1.5 border-b border-[var(--border-subtle)] pb-3"
          >
            {tabs.map((tab) => {
              const active = selectedOs === tab.os;
              return (
                <button
                  key={tab.os}
                  type="button"
                  role="tab"
                  aria-selected={active}
                  onClick={() => {
                    setSelectedOs(tab.os);
                    setCopiedCmd(false);
                  }}
                  className={
                    active
                      ? "rounded-md border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-3 py-1.5 text-xs font-medium text-[var(--text-primary)]"
                      : "rounded-md border border-transparent px-3 py-1.5 text-xs font-medium text-[var(--text-secondary)] transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                  }
                >
                  {t(tab.labelKey)}
                </button>
              );
            })}
          </div>

          <div className="mt-3 flex flex-col gap-2 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-3 sm:flex-row sm:items-center sm:justify-between">
            <pre className="m-0 overflow-x-auto font-mono text-xs text-[var(--text-primary)]">
              <code>{command}</code>
            </pre>
            <button
              type="button"
              onClick={() => void handleCopyCommand()}
              className="inline-flex shrink-0 items-center justify-center gap-1.5 self-start rounded border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1.5 text-xs font-medium text-[var(--text-primary)] transition-colors hover:border-[var(--border-strong)] sm:self-center"
            >
              {copiedCmd ? <IconCheck size={13} /> : <IconCopy size={13} />}
              <span>{copiedCmd ? t("hero.copied") : t("security.verify.copyCommand")}</span>
            </button>
          </div>

          <p className="mt-3 text-xs leading-relaxed text-[var(--text-muted)]">
            {t("security.verify.unsignedNote")}
          </p>
        </div>
      </div>
    </section>
  );
}
