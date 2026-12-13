import { useState } from "react";
import type { MessageKey } from "../i18n";
import { copyToClipboard } from "../lib/downloads";
import type { DetectedOs } from "../lib/platform";
import { IconCheck, IconCopy } from "./Icons";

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
  readonly index: string;
  readonly titleKey: MessageKey;
  readonly bodyKey: MessageKey;
}[] = [
  {
    id: "rustls",
    index: "01",
    titleKey: "security.item.rustls.title",
    bodyKey: "security.item.rustls.body",
  },
  {
    id: "keychain",
    index: "02",
    titleKey: "security.item.keychain.title",
    bodyKey: "security.item.keychain.body",
  },
  {
    id: "guardrails",
    index: "03",
    titleKey: "security.item.guardrails.title",
    bodyKey: "security.item.guardrails.body",
  },
  {
    id: "offline",
    index: "04",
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
      className="scroll-mt-16 border-t border-[var(--border-subtle)] py-16 sm:py-24"
    >
      <div className="mx-auto max-w-5xl px-4 sm:px-6">
        <div className="max-w-xl">
          <h2 className="text-2xl font-semibold tracking-[-0.025em] text-[var(--text-primary)] sm:text-3xl">
            {t("security.title")}
          </h2>
          <p className="mt-3 text-sm leading-relaxed text-[var(--text-secondary)] sm:text-[15px]">
            {t("security.subtitle")}
          </p>
        </div>

        {/* Clean numbered editorial ledger — no repetitive shield icon cards */}
        <dl className="mt-10 grid grid-cols-1 gap-x-10 gap-y-8 border-t border-[var(--border-subtle)] pt-8 md:grid-cols-2">
          {SECURITY_ITEMS.map((item) => (
            <div key={item.id} className="flex items-start gap-4">
              <span className="mt-0.5 shrink-0 font-mono text-xs tabular-nums text-[var(--accent)]">
                {item.index}
              </span>
              <div>
                <dt className="text-[15px] font-semibold tracking-tight text-[var(--text-primary)]">
                  {t(item.titleKey)}
                </dt>
                <dd className="mt-1.5 text-sm leading-relaxed text-[var(--text-secondary)]">
                  {t(item.bodyKey)}
                </dd>
              </div>
            </div>
          ))}
        </dl>

        {/* Compact SHA-256 verification terminal block */}
        <div className="mt-12 rounded-2xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-5 sm:p-6">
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
            className="mt-4 flex flex-wrap gap-1.5"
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
                      ? "rounded-lg border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-3 py-1.5 text-xs font-medium text-[var(--text-primary)]"
                      : "rounded-lg border border-transparent px-3 py-1.5 text-xs font-medium text-[var(--text-secondary)] transition-colors hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                  }
                >
                  {t(tab.labelKey)}
                </button>
              );
            })}
          </div>

          <div className="mt-3 flex flex-col gap-2 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-3.5 py-3 sm:flex-row sm:items-center sm:justify-between">
            <pre className="m-0 overflow-x-auto font-mono text-xs text-[var(--text-primary)]">
              <code>{command}</code>
            </pre>
            <button
              type="button"
              onClick={() => void handleCopyCommand()}
              className="inline-flex shrink-0 items-center justify-center gap-1.5 self-start rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-1.5 text-xs font-medium text-[var(--text-primary)] transition-colors hover:border-[var(--border-strong)] sm:self-center"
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
