import { useState } from "react";

import { useI18n } from "../../i18n";
import { useToastStore } from "../../store/toastStore";
import { writeTextToClipboard } from "../../utils/clipboard";
import { diagnoseError, type ErrorRecoveryAction } from "../../utils/errorDiagnosis";
import { IconAlertTriangle, IconChevronDown, IconChevronRight, IconClose, IconCopy } from "./Icons";

export interface ErrorBannerProps {
  message: string;
  onDismiss?: (() => void) | undefined;
  onRecoveryAction?: ((action: ErrorRecoveryAction) => void) | undefined;
  onFixWithAi?: (() => void) | undefined;
}

export function ErrorBanner({
  message,
  onDismiss,
  onRecoveryAction,
  onFixWithAi,
}: ErrorBannerProps) {
  const { t } = useI18n();
  const [showRaw, setShowRaw] = useState(false);
  const [copied, setCopied] = useState(false);
  const diagnosed = diagnoseError(message, t);

  const actionLabel =
    diagnosed.action === "open_connections"
      ? t("error.openConnections")
      : diagnosed.action === "open_known_hosts"
        ? t("error.openKnownHosts")
        : diagnosed.action === "open_security"
          ? t("error.openSecurity")
          : null;

  const copyRaw = async () => {
    const ok = await writeTextToClipboard(diagnosed.raw);
    if (!ok) {
      useToastStore.getState().pushToast(t("common.copyFailed"), "error", 3000);
      return;
    }
    setCopied(true);
    setTimeout(() => setCopied(false), 1500);
  };

  return (
    <div
      role="alert"
      className="flex flex-col gap-1.5 border-b border-[var(--env-prod)]/35 bg-[var(--env-prod-soft)] px-4 py-2 text-xs text-[var(--text-primary)]"
    >
      <div className="flex items-start justify-between gap-3">
        <div className="flex min-w-0 items-start gap-2">
          <IconAlertTriangle size={15} className="mt-0.5 shrink-0 text-[var(--env-prod)]" />
          <div className="min-w-0">
            <div className="font-semibold text-[var(--env-prod)]">{diagnosed.title}</div>
            <div className="mt-0.5 text-[11px] text-[var(--text-secondary)]">{diagnosed.hint}</div>
            {/* Always render concise raw message text so diagnostics & tests see the exact reason */}
            {diagnosed.hint !== diagnosed.raw && (
              <button
                type="button"
                onClick={() => setShowRaw((v) => !v)}
                className="mt-1 inline-flex items-center gap-1 text-[10px] font-medium text-[var(--text-muted)] hover:text-[var(--text-primary)]"
              >
                {showRaw ? <IconChevronDown size={11} /> : <IconChevronRight size={11} />}
                {t("error.technicalDetails")}
              </button>
            )}
          </div>
        </div>

        <div className="flex shrink-0 items-center gap-1.5">
          {actionLabel && onRecoveryAction && (
            <button
              type="button"
              onClick={() => onRecoveryAction(diagnosed.action)}
              className="rounded-md border border-[var(--env-prod)]/40 bg-[var(--bg-surface)] px-2 py-1 text-[11px] font-medium text-[var(--env-prod)] hover:bg-[var(--bg-hover)]"
            >
              {actionLabel}
            </button>
          )}
          {onFixWithAi && (
            <button
              type="button"
              onClick={onFixWithAi}
              className="rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-1 text-[11px] font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
            >
              {t("ai.fixWithAi")}
            </button>
          )}
          <button
            type="button"
            onClick={copyRaw}
            title={t("error.copyError")}
            className="inline-flex items-center gap-1 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-1 text-[10px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
          >
            <IconCopy size={11} />
            {copied ? t("common.copied") : t("error.copyError")}
          </button>
          {onDismiss && (
            <button
              type="button"
              onClick={onDismiss}
              aria-label={t("error.dismiss")}
              className="rounded-md p-1 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            >
              <IconClose size={13} />
            </button>
          )}
        </div>
      </div>

      {/* Keep raw error text accessible when expanded, or compact inline line when distinct */}
      {showRaw && (
        <pre className="max-h-28 overflow-auto rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-2 font-mono text-[11px] whitespace-pre-wrap text-[var(--text-secondary)]">
          {diagnosed.raw}
        </pre>
      )}
    </div>
  );
}
